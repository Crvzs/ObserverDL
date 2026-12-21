//! Observer OS desktop UI: left rail, observation deck, bottom drawer, and
//! paper footer strip. Rendering is deterministic from a [`UiSnapshot`] and
//! side effects are queued as [`UiCommand`] values for the coordinator.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui, Vec2,
};
use observerdl_core::branding;
use observerdl_core::model::{BackendKind, DownloadId, DownloadState, PackageId, SegmentState};
use observerdl_core::sanitize::{
    combine_stem_with_extension, resolve_safe_child_path, split_filename_extension,
};
use observerdl_core::settings::{CategoryKind, Settings};
use observerdl_resolvers::YtDlpPreset;

use crate::coordinator::{CoordinatorHandle, UiCommand};
use crate::snapshot::{
    extract_source_host, format_bytes, format_eta, format_local_timestamp, format_speed,
    state_pill_label, Badge, DownloadView, EngineState, LogEntry, LogLevel, PackageView,
    SourceKind, UiSnapshot, View,
};
use crate::theme::{
    self, alpha, bone, ButtonKind, BLOOD, BONE_100, BONE_300, BONE_500, BONE_700, INK_700, INK_800,
    INK_850, INK_900, INK_950, SODIUM, VERDIGRIS, YELLOW,
};
use crate::tray::{self, TrayAction};
use crate::urls::{extract_http_urls, ClipboardFilter};

const VIEWS: [View; 5] = [
    View::Grabber,
    View::Downloads,
    View::Completed,
    View::Resolvers,
    View::Settings,
];

/// Active inline rename edit for a staged file in the Grabber.
/// Keeps any recognized extension locked outside the text box so the user
/// cannot accidentally delete `.mp4`, `.zip`, etc. while typing a new name.
struct RenameState {
    download_id: DownloadId,
    stem: String,
    locked_ext: Option<String>,
}

/// State filter tabs on the Downloads view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadsFilter {
    All,
    Active,
    Paused,
    Failed,
}

impl DownloadsFilter {
    const ALL: [DownloadsFilter; 4] = [Self::All, Self::Active, Self::Paused, Self::Failed];

    fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::Failed => "FAILED",
        }
    }
}

/// Source filter tabs on the Completed view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletedSourceFilter {
    All,
    Direct,
    Hoster,
    Mega,
    Video,
}

impl CompletedSourceFilter {
    const ALL: [CompletedSourceFilter; 5] = [
        Self::All,
        Self::Direct,
        Self::Hoster,
        Self::Mega,
        Self::Video,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Direct => "DIRECT",
            Self::Hoster => "HOSTER",
            Self::Mega => "MEGA",
            Self::Video => "VIDEO",
        }
    }
}

/// Observer OS application state, shared by the live GUI and screenshot shell.
pub struct ObserverApp {
    snapshot: UiSnapshot,
    view: View,
    drawer_open: bool,
    selected_download: Option<DownloadId>,
    coordinator: Option<CoordinatorHandle>,
    live: bool,
    add_links_text: String,
    focus_add_links: bool,
    password_inputs: HashMap<PackageId, String>,
    proxy_input: String,
    export_path: String,
    speed_limit_kbps: u32,
    clipboard_filter: ClipboardFilter,
    clipboard_seeded: bool,
    last_clipboard_poll: Option<Instant>,
    force_quit: bool,
    minimized_to_tray_notified: bool,
    focus_on_first_frame: bool,
    /// Active inline rename edit (with any file extension locked separately).
    rename_download: Option<RenameState>,
    /// Download that should receive keyboard focus on the next frame.
    rename_focus: Option<DownloadId>,
    /// Per-package file name filters in the Grabber.
    grabber_filters: HashMap<PackageId, String>,
    /// Search query and state filter on the Downloads view.
    downloads_search: String,
    downloads_filter: DownloadsFilter,
    /// Search query and source filter on the Completed view.
    completed_search: String,
    completed_source_filter: CompletedSourceFilter,
    /// Optional handoff slot used in `run_and_return` mode to preserve the
    /// live `CoordinatorHandle` when closing the window to the system tray.
    coordinator_return: Option<Arc<Mutex<Option<CoordinatorHandle>>>>,
    stay_in_tray: Arc<AtomicBool>,
    tray_notified_shared: Option<Arc<AtomicBool>>,
}

impl ObserverApp {
    /// Builds a read-only app populated from a deterministic fixture.
    pub fn from_fixture(state: &str) -> Self {
        let fixture = crate::fixtures::fixture_for_state(state);
        let speed_limit_kbps = fixture
            .snapshot
            .settings
            .global_speed_limit_bps
            .map(|bps| (bps / 1024) as u32)
            .unwrap_or(0);
        let export_path = fixture
            .snapshot
            .paths
            .data_dir
            .join("observerdl-session.log")
            .to_string_lossy()
            .into_owned();
        Self {
            snapshot: fixture.snapshot,
            view: fixture.view,
            drawer_open: fixture.drawer_open,
            selected_download: fixture.selected_download,
            coordinator: None,
            live: false,
            add_links_text: String::new(),
            focus_add_links: false,
            password_inputs: HashMap::new(),
            proxy_input: String::new(),
            export_path,
            speed_limit_kbps,
            clipboard_filter: ClipboardFilter::new(),
            clipboard_seeded: false,
            last_clipboard_poll: None,
            force_quit: false,
            minimized_to_tray_notified: false,
            focus_on_first_frame: false,
            rename_download: None,
            rename_focus: None,
            grabber_filters: HashMap::new(),
            downloads_search: String::new(),
            downloads_filter: DownloadsFilter::All,
            completed_search: String::new(),
            completed_source_filter: CompletedSourceFilter::All,
            coordinator_return: None,
            stay_in_tray: Arc::new(AtomicBool::new(false)),
            tray_notified_shared: None,
        }
    }

    /// Builds the live app bound to a running coordinator.
    pub fn live(coordinator: CoordinatorHandle, initial_snapshot: UiSnapshot) -> Self {
        let speed_limit_kbps = initial_snapshot
            .settings
            .global_speed_limit_bps
            .map(|bps| (bps / 1024) as u32)
            .unwrap_or(0);
        let export_path = initial_snapshot
            .paths
            .data_dir
            .join("observerdl-session.log")
            .to_string_lossy()
            .into_owned();
        Self {
            snapshot: initial_snapshot,
            view: View::Grabber,
            drawer_open: false,
            selected_download: None,
            coordinator: Some(coordinator),
            live: true,
            add_links_text: String::new(),
            focus_add_links: false,
            password_inputs: HashMap::new(),
            proxy_input: String::new(),
            export_path,
            speed_limit_kbps,
            clipboard_filter: ClipboardFilter::new(),
            clipboard_seeded: false,
            last_clipboard_poll: None,
            force_quit: false,
            minimized_to_tray_notified: false,
            focus_on_first_frame: false,
            rename_download: None,
            rename_focus: None,
            grabber_filters: HashMap::new(),
            downloads_search: String::new(),
            downloads_filter: DownloadsFilter::All,
            completed_search: String::new(),
            completed_source_filter: CompletedSourceFilter::All,
            coordinator_return: None,
            stay_in_tray: Arc::new(AtomicBool::new(false)),
            tray_notified_shared: None,
        }
    }

    /// Configures close-to-tray handoff so `eframe` can destroy the window
    /// (`run_and_return`) while keeping the background coordinator alive.
    pub fn with_tray_handoff(
        mut self,
        coordinator_return: Arc<Mutex<Option<CoordinatorHandle>>>,
        stay_in_tray: Arc<AtomicBool>,
        tray_notified: Arc<AtomicBool>,
    ) -> Self {
        self.coordinator_return = Some(coordinator_return);
        self.stay_in_tray = stay_in_tray;
        self.tray_notified_shared = Some(tray_notified);
        self
    }

    /// Configures the live app to open focused on the Grabber (used by `--focus-grabber`).
    pub fn with_grabber_focus(mut self) -> Self {
        self.view = View::Grabber;
        self.focus_on_first_frame = true;
        self
    }

    /// Human-readable view name, useful for tests and diagnostics.
    pub fn current_view(&self) -> View {
        self.view
    }

    /// Whether the bottom detail drawer is open.
    pub fn drawer_is_open(&self) -> bool {
        self.drawer_open
    }

    fn dispatch(&mut self, command: UiCommand) {
        if !self.live {
            return;
        }
        if let Some(coordinator) = self.coordinator.as_ref() {
            coordinator.send(command);
        }
    }

    fn sync_speed_input(&mut self) {
        let desired = self
            .snapshot
            .settings
            .global_speed_limit_bps
            .map(|bps| (bps / 1024) as u32)
            .unwrap_or(0);
        if self.speed_limit_kbps != desired {
            self.speed_limit_kbps = desired;
        }
    }

    fn submit_settings(&mut self, next: Settings) {
        self.snapshot.settings = next.clone();
        self.speed_limit_kbps = next
            .global_speed_limit_bps
            .map(|bps| (bps / 1024) as u32)
            .unwrap_or(0);
        self.dispatch(UiCommand::UpdateSettings(next));
    }

    fn open_folder_or_notify(&mut self, dir: &Path) {
        if let Err(err) = crate::shell::open_folder(dir) {
            self.dispatch(UiCommand::Notify {
                title: "Could not open folder".to_string(),
                body: err.to_string(),
                is_error: true,
            });
        }
    }

    fn reveal_file_or_notify(&mut self, file: &Path) {
        if let Err(err) = crate::shell::reveal_file(file) {
            self.dispatch(UiCommand::Notify {
                title: "Could not reveal file".to_string(),
                body: err.to_string(),
                is_error: true,
            });
        }
    }

    fn notify_clipboard_empty(&mut self) {
        self.dispatch(UiCommand::Notify {
            title: "Clipboard empty".to_string(),
            body: "The clipboard is empty or could not be read".to_string(),
            is_error: false,
        });
    }

    /// Renders a full Observer OS frame. Public so the screenshot harness can
    /// drive the exact same UI without a coordinator or tray.
    pub fn draw(&mut self, ctx: &egui::Context) {
        self.sync_speed_input();
        if self.focus_on_first_frame {
            self.focus_on_first_frame = false;
            self.view = View::Grabber;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        egui::TopBottomPanel::top("observer-top-strip")
            .exact_height(44.0)
            .frame(theme::top_strip_frame())
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    theme::logo(ui, 26.0);
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(branding::APP_NAME)
                            .font(theme::display(19.0))
                            .color(BONE_100),
                    );
                    ui.label(
                        RichText::new("OBSERVER OS")
                            .font(theme::mono(8.5))
                            .color(BONE_500),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (pill_label, pill_dot) = match self.snapshot.engine_state {
                            EngineState::Idle if self.snapshot.aggregate_speed_bps == 0 => {
                                ("IDLE".to_string(), BONE_500)
                            }
                            other => (
                                format!(
                                    "{} · {}",
                                    format_speed(self.snapshot.aggregate_speed_bps),
                                    other.label()
                                ),
                                if other == EngineState::Active {
                                    SODIUM
                                } else {
                                    BONE_500
                                },
                            ),
                        };
                        theme::status_pill(ui, &pill_label, pill_dot, BONE_300);
                        ui.label(
                            RichText::new(format!(
                                "{} / {}",
                                self.view.number(),
                                self.view.title().to_ascii_uppercase()
                            ))
                            .font(theme::mono(9.0))
                            .color(BONE_500),
                        );
                    });
                });
            });

        self.draw_footer(ctx);

        egui::SidePanel::left("observer-rail")
            .resizable(true)
            .default_width(248.0)
            .min_width(210.0)
            .max_width(340.0)
            .frame(theme::rail_frame())
            .show(ctx, |ui| {
                self.draw_rail(ui);
            });

        if self.drawer_open {
            self.draw_drawer(ctx);
        }

        egui::CentralPanel::default()
            .frame(theme::central_frame())
            .show(ctx, |ui| match self.view {
                View::Grabber => self.draw_grabber(ui),
                View::Downloads => self.draw_downloads(ui),
                View::Completed => self.draw_completed(ui),
                View::Resolvers => self.draw_resolvers(ui),
                View::Settings => self.draw_settings(ui),
            });

        self.draw_toasts(ctx);
    }

    fn draw_footer(&mut self, ctx: &egui::Context) {
        let engine = self.snapshot.engine_state;
        let engine_color = match engine {
            EngineState::Idle => BONE_500,
            EngineState::Active => VERDIGRIS,
            EngineState::Paused => SODIUM,
            EngineState::QuotaPaused => SODIUM,
        };
        let bundle = self.snapshot.registry.bundle_version.clone();
        let speed = format_speed(self.snapshot.aggregate_speed_bps);
        let clipboard_on = self.snapshot.settings.clipboard_watch;
        let proxy_active = !self.snapshot.settings.encrypted_proxies.is_empty()
            || !self.snapshot.proxies.is_empty();
        let mut toggle_clipboard = false;
        let mut toggle_drawer = false;

        egui::TopBottomPanel::bottom("observer-footer")
            .exact_height(34.0)
            .frame(
                egui::Frame::new()
                    .fill(INK_900)
                    .stroke(Stroke::new(1.0_f32, bone(30)))
                    .inner_margin(egui::Margin::symmetric(14, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let text = |s: &str| RichText::new(s).font(theme::mono(8.5)).color(BONE_300);
                    let sep = || RichText::new("|").font(theme::mono(8.5)).color(BONE_500);
                    ui.label(
                        RichText::new("●")
                            .font(theme::mono(8.0))
                            .color(engine_color),
                    );
                    ui.label(text(&format!("ENGINE {}", engine.label())));
                    ui.label(sep());
                    ui.label(text(&format!("SPEED {speed}")));
                    ui.label(sep());
                    if proxy_active {
                        ui.label(text(&format!(
                            "PROXY POOL {}/{} HEALTHY",
                            self.snapshot.proxies_healthy,
                            self.snapshot
                                .proxies
                                .len()
                                .max(self.snapshot.settings.encrypted_proxies.len())
                        )));
                    } else {
                        ui.label(text("PROXY POOL OFF"));
                    }
                    ui.label(sep());
                    ui.label(text(&format!("BUNDLE {bundle}")));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if footer_button(
                            ui,
                            if self.drawer_open {
                                "HIDE DRAWER"
                            } else {
                                "DRAWER"
                            },
                            self.drawer_open,
                        ) {
                            toggle_drawer = true;
                        }
                        ui.label(sep());
                        if footer_button(
                            ui,
                            if clipboard_on {
                                "CLIPBOARD WATCH ON"
                            } else {
                                "CLIPBOARD WATCH OFF"
                            },
                            clipboard_on,
                        ) {
                            toggle_clipboard = true;
                        }
                    });
                });
            });

        if toggle_clipboard {
            let mut next = self.snapshot.settings.clone();
            next.clipboard_watch = !next.clipboard_watch;
            self.submit_settings(next);
        }
        if toggle_drawer {
            self.drawer_open = !self.drawer_open;
        }
    }

    fn draw_rail(&mut self, ui: &mut Ui) {
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            theme::logo(ui, 34.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(branding::APP_NAME)
                        .font(theme::display(20.0))
                        .color(BONE_100),
                );
                ui.label(
                    RichText::new("OBSERVATION DECK")
                        .font(theme::mono(7.5))
                        .color(BONE_500),
                );
            });
        });
        ui.add_space(14.0);
        theme::hairline(ui);
        ui.add_space(12.0);

        if theme::button(ui, "+  ADD LINKS", ButtonKind::Primary, true).clicked() {
            self.view = View::Grabber;
            self.focus_add_links = true;
        }
        ui.add_space(12.0);

        let counts = [
            self.snapshot.grabber_count(),
            self.snapshot.downloads_count(),
            self.snapshot.completed_count(),
            0,
            0,
        ];
        for (index, view) in VIEWS.into_iter().enumerate() {
            if nav_row(
                ui,
                view.number(),
                view.title(),
                counts[index],
                self.view == view,
            )
            .clicked()
            {
                self.view = view;
            }
            ui.add_space(3.0);
        }

        ui.add_space(8.0);
        theme::hairline(ui);
        ui.add_space(10.0);

        ui.label(
            RichText::new("AGGREGATE SPEED")
                .font(theme::mono(8.0))
                .color(BONE_500),
        );
        ui.label(
            RichText::new(format_speed(self.snapshot.aggregate_speed_bps))
                .font(theme::display(26.0))
                .color(SODIUM),
        );
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            if theme::button(ui, "Pause All", ButtonKind::Secondary, true).clicked() {
                self.dispatch(UiCommand::PauseAll);
            }
            if theme::button(ui, "Resume All", ButtonKind::Secondary, true).clicked() {
                self.dispatch(UiCommand::ResumeAll);
            }
        });

        ui.add_space(8.0);
        ui.label(
            RichText::new("GLOBAL SPEED LIMIT (KB/s)")
                .font(theme::mono(8.0))
                .color(BONE_500),
        );
        ui.horizontal(|ui| {
            let before = self.speed_limit_kbps;
            let response = ui.add(
                egui::DragValue::new(&mut self.speed_limit_kbps)
                    .speed(128.0)
                    .range(0..=2_000_000)
                    .suffix(" KB/s"),
            );
            if self.speed_limit_kbps != before || response.changed() {
                let bps =
                    (self.speed_limit_kbps > 0).then_some(u64::from(self.speed_limit_kbps) * 1024);
                self.snapshot.settings.global_speed_limit_bps = bps;
                self.dispatch(UiCommand::SetSpeedLimit(bps));
            }
            if self.speed_limit_kbps == 0 {
                ui.label(
                    RichText::new("UNLIMITED")
                        .font(theme::mono(8.0))
                        .color(VERDIGRIS),
                );
            }
        });

        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(14.0);
            ui.label(
                RichText::new(format!("BUNDLE {}", self.snapshot.registry.bundle_version))
                    .font(theme::mono(8.0))
                    .color(BONE_500),
            );
            ui.label(
                RichText::new(if self.snapshot.paths.is_portable {
                    "PORTABLE MODE"
                } else {
                    "INSTALLED MODE"
                })
                .font(theme::mono(8.0))
                .color(BONE_500),
            );
            ui.add_space(6.0);
            theme::rainbow_rule(ui);
            ui.add_space(8.0);
        });
    }

    fn draw_grabber(&mut self, ui: &mut Ui) {
        let grabber = self
            .snapshot
            .grabber_packages()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let total_files: usize = grabber.iter().map(|p| p.downloads.len()).sum();
        let total_bytes: u64 = grabber.iter().map(PackageView::total_bytes).sum();
        let any_selected_grabbed = grabber.iter().any(|package| {
            package
                .downloads
                .iter()
                .any(|download| download.state == DownloadState::Grabbed && download.selected)
        });

        egui::ScrollArea::vertical()
            .id_salt("grabber-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(12.0);
                theme::section_header(
                    ui,
                    View::Grabber.number(),
                    View::Grabber.title(),
                    &format!("{} package(s) awaiting start", grabber.len()),
                );
                ui.add_space(12.0);

                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("PASTE LINKS")
                            .font(theme::mono(9.0))
                            .color(SODIUM),
                    );
                    ui.label(
                        RichText::new(
                            "Paste one or many http:// or https:// links. Resolver handling stays local until you press Stage Links.",
                        )
                        .font(theme::ui_font(11.5))
                        .color(BONE_300),
                    );
                    ui.add_space(4.0);
                    let edit = TextEdit::multiline(&mut self.add_links_text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://mega.nz/folder/...   https://www.mediafire.com/file/...   https://example.test/archive.zip");
                    let response = ui.add(edit);
                    if self.focus_add_links {
                        response.request_focus();
                        self.focus_add_links = false;
                    }
                    let has_add_text = !self.add_links_text.is_empty();
                    let mut add_menu_action: Option<AddLinksMenuAction> = None;
                    response.context_menu(|ui| {
                        add_links_context_menu(ui, has_add_text, &mut add_menu_action);
                    });
                    match add_menu_action {
                        Some(AddLinksMenuAction::Paste) => {
                            if let Some(clipboard_text) = read_clipboard_nonempty() {
                                append_clipboard_text(&mut self.add_links_text, &clipboard_text);
                            } else {
                                self.notify_clipboard_empty();
                            }
                        }
                        Some(AddLinksMenuAction::PasteAndStage) => {
                            if let Some(clipboard_text) = read_clipboard_nonempty() {
                                if extract_http_urls(&clipboard_text).is_empty() {
                                    self.dispatch(UiCommand::Notify {
                                        title: "No links found".to_string(),
                                        body: "The clipboard text does not contain an http:// or https:// URL".to_string(),
                                        is_error: true,
                                    });
                                } else {
                                    self.dispatch(UiCommand::AddLinks(clipboard_text));
                                    self.view = View::Grabber;
                                }
                            } else {
                                self.notify_clipboard_empty();
                            }
                        }
                        Some(AddLinksMenuAction::Copy) => {
                            let _ = write_clipboard_text(&self.add_links_text);
                        }
                        Some(AddLinksMenuAction::Clear) => self.add_links_text.clear(),
                        None => {}
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let text = self.add_links_text.trim().to_string();
                        let enabled = !text.is_empty();
                        if theme::button(ui, "Stage Links", ButtonKind::Primary, enabled).clicked()
                        {
                            self.dispatch(UiCommand::AddLinks(text));
                            self.add_links_text.clear();
                            self.view = View::Grabber;
                        }
                        if theme::button(
                            ui,
                            "Start All Grabbed",
                            ButtonKind::Secondary,
                            !grabber.is_empty() && any_selected_grabbed,
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::StartAllGrabbed);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new("CLIPBOARD WATCH IS OPT-IN IN SETTINGS")
                                    .font(theme::mono(8.0))
                                    .color(BONE_500),
                            );
                        });
                    });
                });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    theme::stat_cell(ui, "PACKAGES", &grabber.len().to_string(), BONE_100);
                    ui.add_space(28.0);
                    theme::stat_cell(ui, "FILES", &total_files.to_string(), BONE_100);
                    ui.add_space(28.0);
                    theme::stat_cell(ui, "TOTAL SIZE", &format_bytes(total_bytes), SODIUM);
                    ui.add_space(28.0);
                    theme::stat_cell(
                        ui,
                        "MEDIA TOOLS",
                        if self.snapshot.tools.has_ytdlp() {
                            "READY"
                        } else {
                            "NEEDED"
                        },
                        if self.snapshot.tools.has_ytdlp() {
                            VERDIGRIS
                        } else {
                            SODIUM
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::button(ui, "Install Media Tools", ButtonKind::Secondary, true)
                            .clicked()
                        {
                            self.dispatch(UiCommand::InstallMediaTools);
                        }
                    });
                });

                ui.add_space(12.0);
                if grabber.is_empty() {
                    empty_state(
                        ui,
                        "NO LINKS IN GRABBER",
                        "Paste a Mega folder, hoster link, video URL, or direct file link above. Staged links appear here grouped as packages.",
                    );
                    return;
                }

                for package in grabber {
                    self.draw_grabber_package(ui, &package);
                    ui.add_space(12.0);
                }
                ui.add_space(20.0);
            });
    }

    fn draw_grabber_package(&mut self, ui: &mut Ui, package: &PackageView) {
        let missing_ytdlp = package
            .downloads
            .iter()
            .any(|d| d.backend == BackendKind::YtDlp)
            && !self.snapshot.tools.has_ytdlp();
        let total_count = package.downloads.len();
        let selected_count = package
            .downloads
            .iter()
            .filter(|d| d.selected)
            .count();
        let selected_bytes: u64 = package
            .downloads
            .iter()
            .filter(|d| d.selected)
            .filter_map(|d| d.total_bytes)
            .sum();
        let selected_grabbed = package
            .downloads
            .iter()
            .filter(|d| d.state == DownloadState::Grabbed && d.selected)
            .count();
        let all_ids: Vec<DownloadId> = package.downloads.iter().map(|d| d.id).collect();
        let is_multi_file = total_count > 1;
        let filter_supported = total_count >= 8;
        let mut filter_text = if filter_supported {
            self.grabber_filters
                .get(&package.id)
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mut remove_package = false;
        let mut start_package = false;
        let mut choose_folder = false;
        let mut auto_extract_changed: Option<bool> = None;
        let mut select_all = false;
        let mut deselect_all = false;
        let mut select_matching = false;
        let mut install_media_tools = false;
        let mut set_preset: Option<(DownloadId, YtDlpPreset)> = None;
        let mut clipboard_empty_notice = false;

        theme::card_frame().show(ui, |ui| {
            let badge_color = badge_color(package.badge);
            ui.horizontal(|ui| {
                tag(
                    ui,
                    92.0,
                    20.0,
                    package.source.label(),
                    INK_950,
                    SODIUM,
                    SODIUM,
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(theme::elide(&package.name, 44))
                        .font(theme::display(18.0))
                        .color(BONE_100),
                );
                theme::status_pill(ui, package.badge.label(), badge_color, badge_color);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::small(ui, "REMOVE").clicked() {
                        remove_package = true;
                    }
                    let can_start = selected_grabbed > 0 && !missing_ytdlp;
                    if theme::button(ui, "Start Download", ButtonKind::Primary, can_start).clicked()
                    {
                        start_package = true;
                    }
                });
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} file(s)  ·  {}",
                        total_count,
                        format_bytes(package.total_bytes())
                    ))
                    .font(theme::mono(9.0))
                    .color(BONE_500),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if package.custom_dest_dir {
                        dynamic_tag(ui, "CUSTOM FOLDER", BONE_300, INK_850, bone(50));
                    } else if let Some(category) = &package.category_label {
                        dynamic_tag(
                            ui,
                            &format!("AUTO · {}", category.to_ascii_uppercase()),
                            SODIUM,
                            INK_850,
                            alpha(SODIUM, 90),
                        );
                    }
                });
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                if theme::small(ui, "CHOOSE FOLDER").clicked() {
                    choose_folder = true;
                }
                let mut auto_extract = package.auto_extract;
                if ui
                    .checkbox(
                        &mut auto_extract,
                        RichText::new("Auto-extract archives").font(theme::ui_font(11.0)),
                    )
                    .changed()
                {
                    auto_extract_changed = Some(auto_extract);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("DESTINATION · {}", package.dest_dir.display()))
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                });
            });

            if is_multi_file {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let summary_color = if selected_count == 0 { BLOOD } else { BONE_300 };
                    ui.label(
                        RichText::new(format!(
                            "{} / {} selected  ·  {} of {}",
                            selected_count,
                            total_count,
                            format_bytes(selected_bytes),
                            format_bytes(package.total_bytes())
                        ))
                        .font(theme::mono(8.5))
                        .color(summary_color),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::small(ui, "DESELECT ALL").clicked() {
                            deselect_all = true;
                        }
                        if theme::small(ui, "SELECT ALL").clicked() {
                            select_all = true;
                        }
                    });
                });
            }

            if filter_supported {
                ui.add_space(4.0);
                let filter_active = !filter_text.trim().is_empty();
                ui.horizontal(|ui| {
                    let has_filter_text = !filter_text.is_empty();
                    let mut filter_menu_action: Option<TextMenuAction> = None;
                    let response = ui.add(
                        TextEdit::singleline(&mut filter_text)
                            .desired_width(250.0)
                            .font(theme::mono(9.0))
                            .hint_text("Filter files..."),
                    );
                    response.context_menu(|ui| {
                        single_line_context_menu(ui, has_filter_text, &mut filter_menu_action);
                    });
                    match filter_menu_action {
                        Some(TextMenuAction::Paste) => {
                            if let Some(clipboard_text) = read_clipboard_nonempty() {
                                filter_text = normalize_single_line(&clipboard_text);
                            } else {
                                clipboard_empty_notice = true;
                            }
                        }
                        Some(TextMenuAction::Clear) => filter_text.clear(),
                        None => {}
                    }
                    if filter_active && theme::small(ui, "SELECT MATCHING").clicked() {
                        select_matching = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if filter_active {
                            let matches = package
                                .downloads
                                .iter()
                                .filter(|download| download_matches_filter(download, &filter_text))
                                .count();
                            ui.label(
                                RichText::new(format!("{matches} MATCHING"))
                                    .font(theme::mono(8.0))
                                    .color(BONE_500),
                            );
                        }
                    });
                });
            }

            let filter_changed = self
                .grabber_filters
                .get(&package.id)
                .map(String::as_str)
                != Some(filter_text.as_str());
            if filter_changed {
                if filter_text.is_empty() {
                    self.grabber_filters.remove(&package.id);
                } else {
                    self.grabber_filters.insert(package.id, filter_text.clone());
                }
            }

            if missing_ytdlp {
                ui.add_space(8.0);
                theme::inset_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Media tools needed for video links")
                                .font(theme::ui_font(11.5))
                                .color(SODIUM),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::small(ui, "INSTALL MEDIA TOOLS").clicked() {
                                install_media_tools = true;
                            }
                        });
                    });
                });
            }

            let video_dl = package
                .downloads
                .iter()
                .find(|d| d.backend == BackendKind::YtDlp);
            if let Some(video_dl) = video_dl {
                let quality = video_dl.preset;
                let video_id = video_dl.id;
                let allowed = &video_dl.available_presets;
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("VIDEO QUALITY")
                            .font(theme::mono(8.5))
                            .color(BONE_500),
                    );
                    for (preset, label) in [
                        (YtDlpPreset::Best, "Best"),
                        (YtDlpPreset::P1080, "1080p"),
                        (YtDlpPreset::P720, "720p"),
                        (YtDlpPreset::Audio, "Audio only"),
                    ] {
                        if !allowed.is_empty() && !allowed.contains(&preset) {
                            continue;
                        }
                        if theme::chip(ui, label, quality == preset).clicked() {
                            set_preset = Some((video_id, preset));
                        }
                    }
                });
            }

            ui.add_space(8.0);
            theme::hairline(ui);
            ui.add_space(6.0);

            let filter_active = !filter_text.trim().is_empty();
            let visible: Vec<DownloadView> = package
                .downloads
                .iter()
                .filter(|download| {
                    !filter_active || download_matches_filter(download, &filter_text)
                })
                .cloned()
                .collect();
            let uses_tree = package.source == SourceKind::MegaFolder
                || package
                    .downloads
                    .iter()
                    .any(|d| d.filename.contains('/') || d.filename.contains('\\'));
            if visible.is_empty() {
                ui.label(
                    RichText::new(format!("No files match \"{}\"", filter_text.trim()))
                        .font(theme::mono(9.0))
                        .color(BONE_500),
                );
            } else if uses_tree {
                let mut root = DirNode::default();
                for download in &visible {
                    root.insert(download);
                }
                root.render(self, ui, package.id, 0);
            } else {
                for download in &visible {
                    self.draw_grabber_file(ui, download, package.id, 0);
                }
            }
        });

        if clipboard_empty_notice {
            self.notify_clipboard_empty();
        }
        if (remove_package || start_package)
            && self
                .rename_download
                .as_ref()
                .is_some_and(|state| all_ids.contains(&state.download_id))
        {
            self.rename_download = None;
            self.rename_focus = None;
        }
        if remove_package {
            self.dispatch(UiCommand::RemovePackage(package.id));
        }
        if start_package {
            self.dispatch(UiCommand::StartPackage(package.id));
        }
        if choose_folder {
            if let Some(picked) = rfd::FileDialog::new()
                .set_directory(&package.dest_dir)
                .pick_folder()
            {
                self.dispatch(UiCommand::UpdatePackage {
                    package_id: package.id,
                    dest_dir: picked,
                    auto_extract: package.auto_extract,
                });
            }
        }
        if let Some(auto_extract) = auto_extract_changed {
            self.dispatch(UiCommand::UpdatePackage {
                package_id: package.id,
                dest_dir: package.dest_dir.clone(),
                auto_extract,
            });
        }
        if select_all {
            self.dispatch(UiCommand::SetDownloadsSelected {
                download_ids: all_ids.clone(),
                selected: true,
            });
        }
        if deselect_all {
            self.dispatch(UiCommand::SetDownloadsSelected {
                download_ids: all_ids,
                selected: false,
            });
        }
        if select_matching {
            let matching: Vec<DownloadId> = package
                .downloads
                .iter()
                .filter(|download| download_matches_filter(download, &filter_text))
                .map(|download| download.id)
                .collect();
            if !matching.is_empty() {
                self.dispatch(UiCommand::SetDownloadsSelected {
                    download_ids: matching,
                    selected: true,
                });
            }
        }
        if let Some((download_id, preset)) = set_preset {
            self.dispatch(UiCommand::SetPreset {
                download_id,
                preset,
            });
        }
        if install_media_tools {
            self.dispatch(UiCommand::InstallMediaTools);
        }
    }

    fn draw_grabber_rename_row(&mut self, ui: &mut Ui, download: &DownloadView, depth: usize) {
        let focus_pending = self.rename_focus == Some(download.id);
        let mut clear_focus = false;
        let mut save = false;
        let mut cancel = false;
        let mut menu_action: Option<TextMenuAction> = None;
        let mut submitted: Option<String> = None;
        if let Some(state) = self.rename_download.as_mut() {
            ui.horizontal(|ui| {
                ui.add_space(depth as f32 * 14.0 + 6.0);
                ui.label(RichText::new("FILE").font(theme::mono(7.5)).color(SODIUM));
                let mut output = TextEdit::singleline(&mut state.stem)
                    .desired_width(240.0)
                    .font(theme::mono(10.0))
                    .hint_text("New filename")
                    .show(ui);
                if let Some(ext) = state.locked_ext.as_deref() {
                    let ext_frame = egui::Frame::new()
                        .fill(INK_850)
                        .stroke(Stroke::new(1.0_f32, bone(45)))
                        .inner_margin(egui::Margin::symmetric(6, 3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(ext)
                                    .font(theme::mono(9.5))
                                    .color(SODIUM),
                            );
                        });
                    ext_frame
                        .response
                        .on_hover_text("File extension is preserved automatically");
                }
                if focus_pending {
                    output.response.request_focus();
                    let len = state.stem.chars().count();
                    output.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(len),
                    )));
                    output.state.store(ui.ctx(), output.response.id);
                    clear_focus = true;
                }
                if output.response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    save = true;
                }
                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
                let has_text = !state.stem.is_empty();
                output.response.context_menu(|ui| {
                    single_line_context_menu(ui, has_text, &mut menu_action);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::small(ui, "CANCEL").clicked() {
                        cancel = true;
                    }
                    if theme::small(ui, "SAVE").clicked() {
                        save = true;
                    }
                });
            });
            if save {
                submitted = Some(combine_stem_with_extension(
                    &state.stem,
                    state.locked_ext.as_deref(),
                ));
            }
        }
        if clear_focus {
            self.rename_focus = None;
        }
        match menu_action {
            Some(TextMenuAction::Paste) => {
                if let Some(clipboard_text) = read_clipboard_nonempty() {
                    if let Some(state) = self.rename_download.as_mut() {
                        let pasted = normalize_single_line(&clipboard_text);
                        if let Some(ext) = state.locked_ext.as_deref() {
                            if pasted.len() > ext.len()
                                && pasted[pasted.len() - ext.len()..].eq_ignore_ascii_case(ext)
                            {
                                state.stem = pasted[..pasted.len() - ext.len()].to_string();
                            } else {
                                state.stem = pasted;
                            }
                        } else {
                            state.stem = pasted;
                        }
                    }
                    self.rename_focus = self
                        .rename_download
                        .as_ref()
                        .map(|state| state.download_id);
                } else {
                    self.notify_clipboard_empty();
                }
            }
            Some(TextMenuAction::Clear) => {
                if let Some(state) = self.rename_download.as_mut() {
                    state.stem.clear();
                }
            }
            None => {}
        }
        if cancel {
            self.rename_download = None;
            self.rename_focus = None;
            return;
        }
        if let Some(new_name) = submitted {
            if let Some(state) = self.rename_download.take() {
                self.rename_focus = None;
                self.dispatch(UiCommand::RenameDownload {
                    download_id: state.download_id,
                    new_filename: new_name,
                });
            }
        }
    }

    fn draw_grabber_file(
        &mut self,
        ui: &mut Ui,
        download: &DownloadView,
        package_id: PackageId,
        depth: usize,
    ) {
        let _ = package_id;
        if self
            .rename_download
            .as_ref()
            .is_some_and(|state| state.download_id == download.id)
        {
            self.draw_grabber_rename_row(ui, download, depth);
            return;
        }
        let selected = download.selected;
        let name_color = if selected { BONE_100 } else { BONE_500 };
        let detail_color = if selected { BONE_500 } else { BONE_700 };
        let mut selection_toggle: Option<bool> = None;
        let mut start_rename = false;
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 14.0 + 6.0);
            let mut checked = selected;
            if ui.add(egui::Checkbox::new(&mut checked, "")).changed() {
                selection_toggle = Some(checked);
            }
            ui.label(RichText::new("FILE").font(theme::mono(7.5)).color(BONE_500));
            let display_name = theme::elide(&download.filename, 48);
            let name_response = ui.label(
                RichText::new(&display_name)
                    .font(theme::mono(10.0))
                    .color(name_color),
            );
            if download.filename.chars().count() > 48 {
                name_response.on_hover_text(&download.filename);
            }
            if download.backend == BackendKind::YtDlp {
                ui.label(
                    RichText::new(format!("[{}]", download.preset.as_str()))
                        .font(theme::mono(8.0))
                        .color(if selected { SODIUM } else { BONE_500 }),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if download.state == DownloadState::Grabbed
                    && theme::small(ui, "RENAME").clicked()
                {
                    start_rename = true;
                }
            });
        });
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 14.0 + 28.0);
            ui.label(
                RichText::new(format!(
                    "{}  ·  {}",
                    download
                        .total_bytes
                        .map(format_bytes)
                        .unwrap_or_else(|| "Size unknown".into()),
                    download.status_text()
                ))
                .font(theme::mono(8.5))
                .color(detail_color),
            );
            let color = badge_color(download.badge);
            if !download.badge.label().is_empty() {
                tag(
                    ui,
                    78.0,
                    17.0,
                    download.badge.label(),
                    if selected { color } else { BONE_500 },
                    INK_850,
                    alpha(color, if selected { 90 } else { 45 }),
                );
            }
        });
        ui.add_space(3.0);
        if let Some(selected_value) = selection_toggle {
            self.dispatch(UiCommand::SetDownloadSelected {
                download_id: download.id,
                selected: selected_value,
            });
        }
        if start_rename {
            let leaf = leaf_display_name(&download.filename);
            let (stem, locked_ext) = split_filename_extension(leaf);
            self.rename_download = Some(RenameState {
                download_id: download.id,
                stem: stem.to_string(),
                locked_ext: locked_ext.map(ToString::to_string),
            });
            self.rename_focus = Some(download.id);
        }
    }

    fn draw_downloads(&mut self, ui: &mut Ui) {
        let packages = self
            .snapshot
            .download_packages()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let total_packages = packages.len();
        let active_files: usize = packages
            .iter()
            .flat_map(|p| p.downloads.iter())
            .filter(|d| d.is_active())
            .count();
        let total_speed: u64 = packages.iter().map(PackageView::bytes_per_sec).sum();
        let is_filtered =
            !self.downloads_search.trim().is_empty() || self.downloads_filter != DownloadsFilter::All;
        let filtered: Vec<PackageView> = packages
            .into_iter()
            .filter(|pkg| {
                downloads_package_matches(pkg, &self.downloads_search, self.downloads_filter)
            })
            .collect();
        let mut reset_filters = false;
        let mut clipboard_empty_notice = false;

        egui::ScrollArea::vertical()
            .id_salt("downloads-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(12.0);
                theme::section_header(
                    ui,
                    View::Downloads.number(),
                    View::Downloads.title(),
                    &format!("{} active package(s)", total_packages),
                );
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    theme::stat_cell(ui, "ACTIVE FILES", &active_files.to_string(), BONE_100);
                    ui.add_space(28.0);
                    theme::stat_cell(ui, "AGGREGATE SPEED", &format_speed(total_speed), SODIUM);
                    ui.add_space(28.0);
                    theme::stat_cell(ui, "ENGINE", self.snapshot.engine_state.label(), VERDIGRIS);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::button(ui, "Pause All", ButtonKind::Secondary, true).clicked() {
                            self.dispatch(UiCommand::PauseAll);
                        }
                        if theme::button(ui, "Resume All", ButtonKind::Secondary, true).clicked() {
                            self.dispatch(UiCommand::ResumeAll);
                        }
                    });
                });
                ui.add_space(12.0);

                if total_packages == 0 {
                    empty_state(
                        ui,
                        "NOTHING DOWNLOADING",
                        "Start a package from the Grabber and its live segmented activity appears here.",
                    );
                    return;
                }

                ui.horizontal_wrapped(|ui| {
                    let has_text = !self.downloads_search.is_empty();
                    let mut menu_action: Option<TextMenuAction> = None;
                    let response = ui.add(
                        TextEdit::singleline(&mut self.downloads_search)
                            .desired_width(280.0)
                            .hint_text("Search files, packages, or sites..."),
                    );
                    response.context_menu(|ui| {
                        single_line_context_menu(ui, has_text, &mut menu_action);
                    });
                    match menu_action {
                        Some(TextMenuAction::Paste) => {
                            if let Some(text) = read_clipboard_nonempty() {
                                self.downloads_search = normalize_single_line(&text);
                            } else {
                                clipboard_empty_notice = true;
                            }
                        }
                        Some(TextMenuAction::Clear) => self.downloads_search.clear(),
                        None => {}
                    }
                    if has_text && theme::small(ui, "CLEAR").clicked() {
                        self.downloads_search.clear();
                    }
                    ui.add_space(8.0);
                    for option in DownloadsFilter::ALL {
                        let active = self.downloads_filter == option;
                        if footer_button(ui, option.label(), active) {
                            self.downloads_filter = option;
                        }
                    }
                    if is_filtered {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "Showing {} of {}",
                                filtered.len(),
                                total_packages
                            ))
                            .font(theme::mono(8.5))
                            .color(BONE_500),
                        );
                    }
                });
                ui.add_space(10.0);

                if filtered.is_empty() {
                    theme::card_frame().show(ui, |ui| {
                        ui.add_space(14.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("NO MATCHING DOWNLOADS")
                                    .font(theme::display(18.0))
                                    .color(BONE_300),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Try a different search term or state filter.")
                                    .font(theme::ui_font(11.0))
                                    .color(BONE_500),
                            );
                            ui.add_space(8.0);
                            if theme::button(ui, "Reset Filters", ButtonKind::Secondary, true)
                                .clicked()
                            {
                                reset_filters = true;
                            }
                        });
                        ui.add_space(14.0);
                    });
                    return;
                }

                for package in filtered {
                    self.draw_download_package(ui, &package);
                    ui.add_space(12.0);
                }
                ui.add_space(20.0);
            });

        if clipboard_empty_notice {
            self.notify_clipboard_empty();
        }
        if reset_filters {
            self.downloads_search.clear();
            self.downloads_filter = DownloadsFilter::All;
        }
    }

    fn draw_download_package(&mut self, ui: &mut Ui, package: &PackageView) {
        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                tag(
                    ui,
                    92.0,
                    20.0,
                    package.source.label(),
                    INK_950,
                    SODIUM,
                    SODIUM,
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(&package.name)
                        .font(theme::display(18.0))
                        .color(BONE_100),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::small(ui, "OPEN FOLDER").clicked() {
                        self.open_folder_or_notify(&package.dest_dir);
                    }
                });
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                let mut meta_parts = vec![
                    format!(
                        "{} / {}",
                        format_bytes(package.downloaded_bytes()),
                        format_bytes(package.total_bytes())
                    ),
                    format_speed(package.bytes_per_sec()),
                ];
                if let Some(host) = package.source_host() {
                    meta_parts.push(host);
                }
                if let Some(ts) = package.display_timestamp() {
                    meta_parts.push(ts);
                }
                meta_parts.push(package.dest_dir.display().to_string());
                ui.label(
                    RichText::new(meta_parts.join("  ·  "))
                        .font(theme::mono(9.0))
                        .color(BONE_300),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.0}%", package.progress_fraction() * 100.0))
                            .font(theme::mono(10.0))
                            .color(SODIUM),
                    );
                });
            });
            let width = (ui.available_width() - 2.0).max(80.0);
            theme::segmented_bar(ui, width, package.progress_fraction(), SODIUM);
            ui.add_space(6.0);

            if let Some(note) = &package.extraction_note {
                ui.label(
                    RichText::new(format!("ARCHIVE · {note}"))
                        .font(theme::mono(8.5))
                        .color(VERDIGRIS),
                );
                ui.add_space(4.0);
            }

            for download in &package.downloads {
                self.draw_download_row(ui, download, package);
                ui.add_space(6.0);
            }
        });
    }

    fn draw_download_row(&mut self, ui: &mut Ui, download: &DownloadView, package: &PackageView) {
        let selected = self.selected_download == Some(download.id);
        let state_color = state_color(download.state);
        let mut clipboard_empty_notice = false;
        theme::inset_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                if selected {
                    ui.label(RichText::new("▸").font(theme::mono(10.0)).color(SODIUM));
                }
                ui.label(
                    RichText::new(&download.filename)
                        .font(theme::mono(10.0))
                        .color(BONE_100),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::status_pill(
                        ui,
                        state_pill_label(download.state),
                        state_color,
                        state_color,
                    );
                });
            });
            ui.add_space(3.0);

            ui.horizontal(|ui| {
                let width = (ui.available_width() * 0.46).max(120.0);
                theme::segment_activity_bar(
                    ui,
                    width,
                    &download.segments,
                    download.total_bytes,
                    download.progress_fraction(),
                    state_color,
                );
                ui.add_space(8.0);
                let eta = download
                    .eta_seconds()
                    .map(format_eta)
                    .unwrap_or_else(|| "--:--".to_string());
                ui.label(
                    RichText::new(format!(
                        "{} / {}  ·  {}  ·  ETA {}",
                        format_bytes(download.downloaded_bytes),
                        download
                            .total_bytes
                            .map(format_bytes)
                            .unwrap_or_else(|| "?".into()),
                        format_speed(download.bytes_per_sec),
                        eta
                    ))
                    .font(theme::mono(8.5))
                    .color(BONE_300),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::small(ui, "INSPECT").clicked() {
                        self.selected_download = Some(download.id);
                        self.drawer_open = true;
                    }
                    if download.is_active() && theme::small(ui, "PAUSE").clicked() {
                        self.dispatch(UiCommand::PauseDownload(download.id));
                    }
                    if matches!(
                        download.state,
                        DownloadState::Paused | DownloadState::PausedQuota | DownloadState::Failed
                    ) && theme::small(ui, "RESUME").clicked()
                    {
                        self.dispatch(UiCommand::ResumeDownload(download.id));
                    }
                    if theme::small(ui, "REMOVE").clicked() {
                        self.dispatch(UiCommand::RemoveDownload(download.id));
                    }
                });
            });

            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(download.status_text())
                        .font(theme::ui_font(11.0))
                        .color(state_color),
                );
                if let Some(host) = extract_source_host(&download.url) {
                    ui.label(RichText::new("·").font(theme::mono(8.0)).color(BONE_700));
                    ui.label(
                        RichText::new(host)
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    )
                    .on_hover_text(&download.url);
                }
                if let Some(ts) = format_local_timestamp(&download.created_at) {
                    ui.label(RichText::new("·").font(theme::mono(8.0)).color(BONE_700));
                    ui.label(
                        RichText::new(ts)
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                }
            });

            if download.state == DownloadState::PasswordNeeded {
                ui.add_space(6.0);
                let mut input = self.password_inputs.remove(&package.id).unwrap_or_default();
                let mut submitted: Option<String> = None;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("ARCHIVE PASSWORD")
                            .font(theme::mono(8.5))
                            .color(SODIUM),
                    );
                    let has_password = !input.is_empty();
                    let mut pass_menu_action: Option<TextMenuAction> = None;
                    let response = ui.add(
                        TextEdit::singleline(&mut input)
                            .password(true)
                            .desired_width(220.0)
                            .hint_text("Enter password (kept in memory only)"),
                    );
                    response.context_menu(|ui| {
                        single_line_context_menu(ui, has_password, &mut pass_menu_action);
                    });
                    match pass_menu_action {
                        Some(TextMenuAction::Paste) => {
                            if let Some(clipboard_text) = read_clipboard_nonempty() {
                                input = normalize_pasted_password(&clipboard_text);
                            } else {
                                clipboard_empty_notice = true;
                            }
                        }
                        Some(TextMenuAction::Clear) => input.clear(),
                        None => {}
                    }
                    let can_submit = !input.is_empty();
                    if theme::button(ui, "Unlock", ButtonKind::Primary, can_submit).clicked() {
                        submitted = Some(std::mem::take(&mut input));
                    }
                });
                if let Some(password) = submitted {
                    self.dispatch(UiCommand::SubmitArchivePassword {
                        package_id: package.id,
                        password,
                    });
                } else if !input.is_empty() {
                    self.password_inputs.insert(package.id, input);
                }
            }
        });
        if clipboard_empty_notice {
            self.notify_clipboard_empty();
        }
    }

    fn draw_completed(&mut self, ui: &mut Ui) {
        let mut packages = self
            .snapshot
            .completed_packages()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        // Show most recently completed packages first.
        packages.sort_by(|left, right| {
            right
                .sort_timestamp()
                .cmp(left.sort_timestamp())
                .then_with(|| right.id.0.cmp(&left.id.0))
        });
        let total_packages = packages.len();
        let completed_files: usize = packages.iter().map(|p| p.downloads.len()).sum();
        let total_bytes: u64 = packages.iter().map(PackageView::total_bytes).sum();
        let is_filtered = !self.completed_search.trim().is_empty()
            || self.completed_source_filter != CompletedSourceFilter::All;
        let filtered: Vec<PackageView> = packages
            .into_iter()
            .filter(|pkg| {
                completed_package_matches(
                    pkg,
                    &self.completed_search,
                    self.completed_source_filter,
                )
            })
            .collect();
        let mut reset_filters = false;
        let mut clipboard_empty_notice = false;

        egui::ScrollArea::vertical()
            .id_salt("completed-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(12.0);
                theme::section_header(
                    ui,
                    View::Completed.number(),
                    View::Completed.title(),
                    &format!("{} finished package(s)", total_packages),
                );
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    theme::stat_cell(ui, "PACKAGES", &total_packages.to_string(), VERDIGRIS);
                    ui.add_space(28.0);
                    theme::stat_cell(ui, "FILES", &completed_files.to_string(), BONE_100);
                    ui.add_space(28.0);
                    theme::stat_cell(ui, "SIZE", &format_bytes(total_bytes), BONE_100);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::button(
                            ui,
                            "Clear Completed",
                            ButtonKind::Secondary,
                            total_packages > 0,
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::ClearCompleted);
                        }
                    });
                });
                ui.add_space(12.0);

                if total_packages == 0 {
                    empty_state(
                        ui,
                        "NO COMPLETED PACKAGES YET",
                        "Finished downloads and their extraction results arrive here.",
                    );
                    return;
                }

                ui.horizontal_wrapped(|ui| {
                    let has_text = !self.completed_search.is_empty();
                    let mut menu_action: Option<TextMenuAction> = None;
                    let response = ui.add(
                        TextEdit::singleline(&mut self.completed_search)
                            .desired_width(280.0)
                            .hint_text("Search completed files, sites, or folders..."),
                    );
                    response.context_menu(|ui| {
                        single_line_context_menu(ui, has_text, &mut menu_action);
                    });
                    match menu_action {
                        Some(TextMenuAction::Paste) => {
                            if let Some(text) = read_clipboard_nonempty() {
                                self.completed_search = normalize_single_line(&text);
                            } else {
                                clipboard_empty_notice = true;
                            }
                        }
                        Some(TextMenuAction::Clear) => self.completed_search.clear(),
                        None => {}
                    }
                    if has_text && theme::small(ui, "CLEAR").clicked() {
                        self.completed_search.clear();
                    }
                    ui.add_space(8.0);
                    for option in CompletedSourceFilter::ALL {
                        let active = self.completed_source_filter == option;
                        if footer_button(ui, option.label(), active) {
                            self.completed_source_filter = option;
                        }
                    }
                    if is_filtered {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "Showing {} of {}",
                                filtered.len(),
                                total_packages
                            ))
                            .font(theme::mono(8.5))
                            .color(BONE_500),
                        );
                    }
                });
                ui.add_space(10.0);

                if filtered.is_empty() {
                    theme::card_frame().show(ui, |ui| {
                        ui.add_space(14.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("NO MATCHING COMPLETED PACKAGES")
                                    .font(theme::display(18.0))
                                    .color(BONE_300),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Try a different search term or source filter.")
                                    .font(theme::ui_font(11.0))
                                    .color(BONE_500),
                            );
                            ui.add_space(8.0);
                            if theme::button(ui, "Reset Filters", ButtonKind::Secondary, true)
                                .clicked()
                            {
                                reset_filters = true;
                            }
                        });
                        ui.add_space(14.0);
                    });
                    return;
                }

                for package in filtered {
                    let extraction = package.extraction_note.clone();
                    theme::card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            theme::status_pill(ui, "COMPLETED", VERDIGRIS, VERDIGRIS);
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(&package.name)
                                    .font(theme::display(18.0))
                                    .color(BONE_100),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::small(ui, "REMOVE FROM HISTORY").clicked() {
                                    self.dispatch(UiCommand::RemovePackage(package.id));
                                }
                                if theme::small(ui, "OPEN FOLDER").clicked() {
                                    self.open_folder_or_notify(&package.dest_dir);
                                }
                            });
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(package.source.label())
                                    .font(theme::mono(9.0))
                                    .color(BONE_300),
                            );
                            if let Some(host) = package.source_host() {
                                ui.label(RichText::new("·").font(theme::mono(9.0)).color(BONE_700));
                                let host_label = ui.label(
                                    RichText::new(host)
                                        .font(theme::mono(9.0))
                                        .color(SODIUM),
                                );
                                if let Some(first_url) =
                                    package.downloads.first().map(|d| d.url.as_str())
                                {
                                    host_label.on_hover_text(first_url);
                                }
                            }
                            ui.label(RichText::new("·").font(theme::mono(9.0)).color(BONE_700));
                            ui.label(
                                RichText::new(format_bytes(package.total_bytes()))
                                    .font(theme::mono(9.0))
                                    .color(BONE_500),
                            );
                            if let Some(ts) = package.display_timestamp() {
                                ui.label(RichText::new("·").font(theme::mono(9.0)).color(BONE_700));
                                ui.label(
                                    RichText::new(ts)
                                        .font(theme::mono(9.0))
                                        .color(BONE_300),
                                );
                            }
                            ui.label(RichText::new("·").font(theme::mono(9.0)).color(BONE_700));
                            ui.label(
                                RichText::new(package.dest_dir.display().to_string())
                                    .font(theme::mono(9.0))
                                    .color(BONE_500),
                            );
                        });
                        if let Some(note) = &extraction {
                            ui.label(
                                RichText::new(note)
                                    .font(theme::ui_font(11.0))
                                    .color(VERDIGRIS),
                            );
                        }
                        ui.add_space(6.0);
                        for download in &package.downloads {
                            ui.horizontal(|ui| {
                                theme::checkmark(ui, 12.0, VERDIGRIS);
                                ui.label(
                                    RichText::new(format!(
                                        "{}  ·  {}",
                                        format_bytes(
                                            download
                                                .total_bytes
                                                .unwrap_or(download.downloaded_bytes)
                                        ),
                                        download.filename
                                    ))
                                    .font(theme::mono(8.0))
                                    .color(BONE_300),
                                );
                                if let Some(host) = extract_source_host(&download.url) {
                                    ui.label(
                                        RichText::new(format!("· {host}"))
                                            .font(theme::mono(7.5))
                                            .color(BONE_500),
                                    )
                                    .on_hover_text(&download.url);
                                }
                                if let Some(ts) = format_local_timestamp(&download.updated_at) {
                                    ui.label(
                                        RichText::new(format!("· {ts}"))
                                            .font(theme::mono(7.5))
                                            .color(BONE_500),
                                    );
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if theme::small(ui, "REVEAL FILE").clicked() {
                                        match resolve_safe_child_path(
                                            &package.dest_dir,
                                            &download.filename,
                                        ) {
                                            Ok(path) => self.reveal_file_or_notify(&path),
                                            Err(err) => self.dispatch(UiCommand::Notify {
                                                title: "Could not reveal file".to_string(),
                                                body: err.to_string(),
                                                is_error: true,
                                            }),
                                        }
                                    }
                                });
                            });
                        }
                    });
                    ui.add_space(12.0);
                }
                ui.add_space(20.0);
            });

        if clipboard_empty_notice {
            self.notify_clipboard_empty();
        }
        if reset_filters {
            self.completed_search.clear();
            self.completed_source_filter = CompletedSourceFilter::All;
        }
    }

    fn draw_resolvers(&mut self, ui: &mut Ui) {
        let registry = self.snapshot.registry.clone();
        let tools = self.snapshot.tools.clone();
        egui::ScrollArea::vertical()
            .id_salt("resolvers-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(12.0);
                theme::section_header(
                    ui,
                    View::Resolvers.number(),
                    View::Resolvers.title(),
                    "signed Lua hosts & on-demand media tools",
                );
                ui.add_space(12.0);

                theme::card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("RESOLVER BUNDLE")
                                    .font(theme::mono(8.5))
                                    .color(BONE_500),
                            );
                            ui.label(
                                RichText::new(&registry.bundle_version)
                                    .font(theme::display(24.0))
                                    .color(SODIUM),
                            );
                        });
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} LUA RESOLVER(S) LOADED",
                                    registry.entries.len()
                                ))
                                .font(theme::mono(9.0))
                                .color(BONE_100),
                            );
                            ui.label(
                                RichText::new(registry.key_note())
                                    .font(theme::mono(8.0))
                                    .color(if registry.signing_key_provisioned {
                                        VERDIGRIS
                                    } else {
                                        BONE_500
                                    }),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::button(ui, "Check for Updates", ButtonKind::Primary, true)
                                .clicked()
                            {
                                self.dispatch(UiCommand::CheckResolverUpdates);
                            }
                        });
                    });
                    if let Some(note) = &registry.update_note {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(note)
                                .font(theme::ui_font(11.0))
                                .color(BONE_300),
                        );
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Offline embedded baseline works immediately. Signed bundle updates are fetched from GitHub Releases only when you press Check for Updates.",
                        )
                        .font(theme::ui_font(10.5))
                        .color(BONE_500),
                    );
                });

                ui.add_space(12.0);
                ui.label(
                    RichText::new("LOADED LUA RESOLVERS")
                        .font(theme::mono(9.0))
                        .color(SODIUM),
                );
                ui.add_space(4.0);
                theme::card_frame().show(ui, |ui| {
                    for (index, entry) in registry.entries.iter().enumerate() {
                        if index > 0 {
                            theme::hairline(ui);
                        }
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{:02}", index + 1))
                                    .font(theme::mono(8.5))
                                    .color(BONE_500),
                            );
                            ui.label(
                                RichText::new(&entry.id)
                                    .font(theme::mono(10.5))
                                    .color(BONE_100),
                            );
                            ui.label(
                                RichText::new(format!("v{}", entry.version))
                                    .font(theme::mono(8.5))
                                    .color(SODIUM),
                            );
                            tag(
                                ui,
                                70.0,
                                18.0,
                                &entry.source.to_ascii_uppercase(),
                                BONE_300,
                                INK_850,
                                bone(40),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(entry.domains.join(", "))
                                        .font(theme::mono(8.0))
                                        .color(BONE_500),
                                );
                            });
                        });
                    }
                });

                ui.add_space(12.0);
                ui.label(
                    RichText::new("MEDIA TOOLS")
                        .font(theme::mono(9.0))
                        .color(SODIUM),
                );
                ui.add_space(4.0);
                theme::card_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("VIDEO & AUDIO EXTRACTOR BINARIES")
                                    .font(theme::mono(9.0))
                                    .color(BONE_100),
                            );
                            let status_label = if tools.yt_dlp.available && tools.ffmpeg.available {
                                "yt-dlp and ffmpeg ready"
                            } else if tools.yt_dlp.available {
                                "yt-dlp ready · ffmpeg optional for stream merging"
                            } else {
                                "Click Install Media Tools to download yt-dlp and LGPL ffmpeg"
                            };
                            ui.label(
                                RichText::new(status_label)
                                    .font(theme::ui_font(11.0))
                                    .color(if tools.yt_dlp.available {
                                        VERDIGRIS
                                    } else {
                                        BONE_500
                                    }),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let btn_label = if tools.yt_dlp.available && tools.ffmpeg.available {
                                "Update Media Tools"
                            } else {
                                "Install Media Tools"
                            };
                            if theme::button(ui, btn_label, ButtonKind::Primary, true).clicked() {
                                self.dispatch(UiCommand::InstallMediaTools);
                            }
                        });
                    });
                    ui.add_space(8.0);
                    theme::hairline(ui);
                    ui.add_space(8.0);
                    tool_row(ui, "yt-dlp", &tools.yt_dlp.summary(), tools.yt_dlp.available);
                    ui.add_space(4.0);
                    tool_row(
                        ui,
                        "ffmpeg (LGPL)",
                        &tools.ffmpeg.summary(),
                        tools.ffmpeg.available,
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "yt-dlp is fetched from its official GitHub release and ffmpeg from an LGPL build; both are SHA-256 verified before install.",
                        )
                        .font(theme::ui_font(10.5))
                        .color(BONE_500),
                    );
                });
                ui.add_space(24.0);
            });
    }

    fn draw_settings(&mut self, ui: &mut Ui) {
        let current = self.snapshot.settings.clone();
        let proxies = self.snapshot.proxies.clone();
        let paths = self.snapshot.paths.clone();
        let browser_host = self.snapshot.browser_host.clone();
        let mut next = current.clone();
        let mut changed = false;
        let mut add_proxy = false;
        let mut remove_proxy: Option<usize> = None;
        let mut clear_proxies = false;
        let mut pick_dir = false;
        let mut pick_category: Option<CategoryKind> = None;
        let mut reset_categories = false;
        let mut open_config = false;
        let mut open_data = false;
        let mut register_browser_host = false;
        let mut unregister_browser_host = false;
        let mut refresh_browser_host = false;
        let mut clipboard_empty_notice = false;

        egui::ScrollArea::vertical()
            .id_salt("settings-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(12.0);
                theme::section_header(
                    ui,
                    View::Settings.number(),
                    View::Settings.title(),
                    "local-first defaults · secrets protected by Windows DPAPI",
                );
                ui.add_space(12.0);

                settings_section(ui, "GENERAL", |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Default download folder")
                                .font(theme::ui_font(11.5))
                                .color(BONE_300),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::small(ui, "CHOOSE").clicked() {
                                pick_dir = true;
                            }
                            let dir_text = next.default_download_dir.display().to_string();
                            let label = ui.label(
                                RichText::new(theme::elide(&dir_text, 42))
                                    .font(theme::mono(8.5))
                                    .color(BONE_100),
                            );
                            if dir_text.chars().count() > 42 {
                                label.on_hover_text(&dir_text);
                            }
                        });
                    });
                    theme::hairline(ui);
                    if setting_drag_u32(
                        ui,
                        "Connections per file",
                        &mut next.max_connections_per_file,
                        1..=32,
                    ) {
                        changed = true;
                    }
                    theme::hairline(ui);
                    let mut split_mib = (next.min_split_bytes / (1024 * 1024)).max(1);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Minimum split size (MiB)")
                                .font(theme::ui_font(11.5))
                                .color(BONE_300),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(egui::DragValue::new(&mut split_mib).speed(1).range(1..=4096))
                                .changed()
                            {
                                next.min_split_bytes = split_mib * 1024 * 1024;
                                changed = true;
                            }
                        });
                    });
                    theme::hairline(ui);
                    let mut limit_kbps = next
                        .global_speed_limit_bps
                        .map(|bps| (bps / 1024) as u32)
                        .unwrap_or(0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Global speed limit (KB/s, 0 = unlimited)")
                                .font(theme::ui_font(11.5))
                                .color(BONE_300),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::DragValue::new(&mut limit_kbps)
                                        .speed(128)
                                        .range(0..=2_000_000),
                                )
                                .changed()
                            {
                                next.global_speed_limit_bps =
                                    (limit_kbps > 0).then_some(u64::from(limit_kbps) * 1024);
                                changed = true;
                            }
                        });
                    });
                });

                ui.add_space(12.0);
                settings_section(ui, "WINDOW & STARTUP", |ui| {
                    if ui
                        .checkbox(
                            &mut next.minimize_to_tray_on_close,
                            RichText::new("Keep running in system tray when window is closed")
                                .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut next.launch_on_startup,
                            RichText::new("Launch ObserverDL minimized on Windows startup")
                                .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.label(
                        RichText::new(
                            "Right-click the system tray icon → Quit ObserverDL to exit completely. Startup writes HKCU\\...\\Run only (no admin required).",
                        )
                        .font(theme::mono(8.0))
                        .color(BONE_500),
                    );
                });

                ui.add_space(12.0);
                settings_section(ui, "CATEGORY FOLDERS", |ui| {
                    if ui
                        .checkbox(
                            &mut next.auto_sort_by_category,
                            RichText::new(
                                "Automatically sort downloads into category folders by file type",
                            )
                            .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(2.0);
                    theme::hairline(ui);
                    ui.add_space(2.0);
                    let previous_spacing = ui.spacing().item_spacing.y;
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for kind in CategoryKind::ALL {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(86.0, 18.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(kind.label().to_ascii_uppercase())
                                            .font(theme::mono(8.5))
                                            .color(BONE_100),
                                    );
                                },
                            );
                            let all_exts = kind.extensions().join(", ");
                            let hint_label = ui.label(
                                RichText::new(theme::elide(kind.extensions_hint(), 34))
                                    .font(theme::mono(7.5))
                                    .color(BONE_500),
                            );
                            hint_label.on_hover_text(&all_exts);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::small(ui, "CHOOSE").clicked() {
                                    pick_category = Some(kind);
                                }
                                let path_text =
                                    next.category_folders.path(kind).display().to_string();
                                let path_label = ui.label(
                                    RichText::new(theme::elide(&path_text, 34))
                                        .font(theme::mono(8.0))
                                        .color(BONE_300),
                                );
                                if path_text.chars().count() > 34 {
                                    path_label.on_hover_text(&path_text);
                                }
                            });
                        });
                    }
                    ui.spacing_mut().item_spacing.y = previous_spacing;
                    ui.add_space(2.0);
                    theme::hairline(ui);
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        if theme::small(ui, "RESET CATEGORY DEFAULTS").clicked() {
                            reset_categories = true;
                        }
                        ui.label(
                            RichText::new(
                                "Auto-sorting applies unless a package uses CHOOSE FOLDER.",
                            )
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                        );
                    });
                });

                ui.add_space(12.0);
                settings_section(ui, "ARCHIVES", |ui| {
                    if ui
                        .checkbox(
                            &mut next.auto_extract_archives,
                            RichText::new(
                                "Auto-extract archives after all package files complete",
                            )
                            .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut next.delete_archives_after_extract,
                            RichText::new("Delete archive files only after verified extraction")
                                .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.label(
                        RichText::new("Encrypted archives never delete source parts; passwords stay in memory for one attempt.")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                });

                ui.add_space(12.0);
                settings_section(ui, "PRIVACY", |ui| {
                    if ui
                        .checkbox(
                            &mut next.auto_check_updates,
                            RichText::new(
                                "Automatically check for updates on launch (off by default)",
                            )
                            .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut next.clipboard_watch,
                            RichText::new(
                                "Watch clipboard for http:// and https:// links (off by default)",
                            )
                            .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.label(
                        RichText::new("Launch performs zero outbound network requests unless you explicitly start a transfer or update check.")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                });

                ui.add_space(12.0);
                settings_section(ui, "PROXY POOL (DPAPI)", |ui| {
                    if ui
                        .checkbox(
                            &mut next.proxy_pool_apply_to_http,
                            RichText::new(
                                "Also route general HTTP downloads through the proxy pool",
                            )
                            .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} healthy · Mega always uses the pool when configured",
                            self.snapshot.proxies_healthy
                        ))
                        .font(theme::mono(8.5))
                        .color(BONE_500),
                    );
                    ui.add_space(4.0);
                    for (index, proxy) in proxies.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{:02}  {proxy}", index + 1))
                                    .font(theme::mono(9.0))
                                    .color(BONE_100),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::small(ui, "REMOVE").clicked() {
                                    remove_proxy = Some(index);
                                }
                            });
                        });
                    }
                    if proxies.is_empty() {
                        ui.label(
                            RichText::new("No proxies configured")
                                .font(theme::mono(9.0))
                                .color(BONE_500),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let has_proxy_text = !self.proxy_input.is_empty();
                        let mut proxy_menu_action: Option<TextMenuAction> = None;
                        let response = ui.add(
                            TextEdit::singleline(&mut self.proxy_input)
                                .desired_width(300.0)
                                .hint_text("http://user:pass@host:port or socks5://..."),
                        );
                        response.context_menu(|ui| {
                            single_line_context_menu(ui, has_proxy_text, &mut proxy_menu_action);
                        });
                        match proxy_menu_action {
                            Some(TextMenuAction::Paste) => {
                                if let Some(clipboard_text) = read_clipboard_nonempty() {
                                    self.proxy_input = normalize_single_line(&clipboard_text);
                                } else {
                                    clipboard_empty_notice = true;
                                }
                            }
                            Some(TextMenuAction::Clear) => self.proxy_input.clear(),
                            None => {}
                        }
                        if theme::button(
                            ui,
                            "Add Proxy",
                            ButtonKind::Secondary,
                            !self.proxy_input.trim().is_empty(),
                        )
                        .clicked()
                        {
                            add_proxy = true;
                        }
                        if theme::button(
                            ui,
                            "Clear Proxies",
                            ButtonKind::Danger,
                            !proxies.is_empty(),
                        )
                        .clicked()
                        {
                            clear_proxies = true;
                        }
                    });
                    ui.label(
                        RichText::new("Proxy credentials are encrypted with Windows DPAPI before saving and shown only in redacted form.")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                });

                ui.add_space(12.0);
                settings_section(ui, "BROWSER EXTENSION HOST (HKCU)", |ui| {
                    if ui
                        .checkbox(
                            &mut next.confirm_browser_downloads,
                            RichText::new(
                                "Ask for filename and folder before starting browser downloads",
                            )
                            .font(theme::ui_font(11.5)),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.label(
                        RichText::new(
                            "Opens a compact confirmation popup for browser-caught files and hover video downloads. Uncheck to start immediately in the background.",
                        )
                        .font(theme::mono(8.0))
                        .color(BONE_500),
                    );
                    ui.add_space(2.0);
                    theme::hairline(ui);
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(
                            "Per-user native-messaging host · no administrator rights or UAC required",
                        )
                        .font(theme::mono(8.0))
                        .color(BONE_500),
                    );
                    ui.add_space(4.0);
                    for entry in &browser_host.entries {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&entry.browser)
                                    .font(theme::ui_font(11.5))
                                    .color(BONE_300),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let status = browser_host.row_status(entry);
                                let color = if entry.registered && entry.points_to_expected {
                                    VERDIGRIS
                                } else if entry.registered {
                                    YELLOW
                                } else {
                                    BONE_500
                                };
                                ui.label(
                                    RichText::new(status)
                                        .font(theme::mono(8.5))
                                        .color(color),
                                );
                            });
                        });
                    }
                    theme::hairline(ui);
                    kv(
                        ui,
                        "Chromium extension ID",
                        &browser_host.chromium_extension_id,
                    );
                    kv(ui, "Firefox add-on ID", &browser_host.firefox_extension_id);
                    if !browser_host.host_exe.as_os_str().is_empty() {
                        kv(
                            ui,
                            "Native host exe",
                            &browser_host.host_exe.display().to_string(),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if theme::button(ui, "Register Browser Host", ButtonKind::Primary, true)
                            .clicked()
                        {
                            register_browser_host = true;
                        }
                        if theme::button(
                            ui,
                            "Unregister Browser Host",
                            ButtonKind::Danger,
                            browser_host.entries.iter().any(|entry| entry.registered),
                        )
                        .clicked()
                        {
                            unregister_browser_host = true;
                        }
                        if theme::small(ui, "REFRESH").clicked() {
                            refresh_browser_host = true;
                        }
                    });
                    if let Some(note) = &browser_host.status_note {
                        ui.label(
                            RichText::new(note)
                                .font(theme::mono(8.0))
                                .color(BONE_300),
                        );
                    }
                    ui.label(
                        RichText::new(
                            "Load extension/chromium in Chrome, Edge, or Brave, or extension/firefox in Firefox. Host manifests live under the app data folder; registry writes target HKCU only.",
                        )
                        .font(theme::mono(8.0))
                        .color(BONE_500),
                    );
                });

                ui.add_space(12.0);
                settings_section(ui, "LOCAL DATA", |ui| {
                    kv(ui, "Config", &paths.config_dir.display().to_string());
                    kv(ui, "Data", &paths.data_dir.display().to_string());
                    kv(ui, "Resolvers", &paths.resolvers_dir.display().to_string());
                    kv(ui, "Tools", &paths.tools_dir.display().to_string());
                    ui.horizontal(|ui| {
                        if theme::small(ui, "OPEN CONFIG FOLDER").clicked() {
                            open_config = true;
                        }
                        if theme::small(ui, "OPEN DATA FOLDER").clicked() {
                            open_data = true;
                        }
                    });
                });

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, "Save Settings", ButtonKind::Primary, true).clicked() {
                        changed = true;
                    }
                    ui.label(
                        RichText::new("Changes also save automatically when a field changes.")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                });
                ui.add_space(28.0);
            });

        if pick_dir {
            if let Some(picked) = rfd::FileDialog::new()
                .set_directory(&next.default_download_dir)
                .pick_folder()
            {
                next.set_default_download_dir(picked);
                changed = true;
            }
        }
        if let Some(kind) = pick_category {
            let current_dir = next.category_folders.path(kind).to_path_buf();
            if let Some(picked) = rfd::FileDialog::new()
                .set_directory(&current_dir)
                .pick_folder()
            {
                *next.category_folders.path_mut(kind) = picked;
                changed = true;
            }
        }
        if reset_categories {
            next.category_folders.reset_to_base(&next.default_download_dir);
            changed = true;
        }
        if clipboard_empty_notice {
            self.notify_clipboard_empty();
        }
        if add_proxy {
            let raw = std::mem::take(&mut self.proxy_input);
            self.dispatch(UiCommand::AddProxy(raw));
        }
        if let Some(index) = remove_proxy {
            self.dispatch(UiCommand::RemoveProxy(index));
        }
        if clear_proxies {
            self.dispatch(UiCommand::ClearProxies);
        }
        if open_config {
            self.open_folder_or_notify(&paths.config_dir);
        }
        if open_data {
            self.open_folder_or_notify(&paths.data_dir);
        }
        if refresh_browser_host {
            self.dispatch(UiCommand::RefreshBrowserHostStatus);
        }
        if register_browser_host {
            self.dispatch(UiCommand::RegisterBrowserHost);
        }
        if unregister_browser_host {
            self.dispatch(UiCommand::UnregisterBrowserHost);
        }
        if changed {
            if next.global_speed_limit_bps != current.global_speed_limit_bps {
                self.dispatch(UiCommand::SetSpeedLimit(next.global_speed_limit_bps));
            }
            self.submit_settings(next);
        }
    }

    fn draw_drawer(&mut self, ctx: &egui::Context) {
        let download = self.selected_download.and_then(|id| {
            self.snapshot
                .packages
                .iter()
                .flat_map(|p| p.downloads.iter())
                .find(|d| d.id == id)
                .cloned()
        });
        let log = self.snapshot.log.clone();
        let mut collapse = false;
        let mut export = false;

        egui::TopBottomPanel::bottom("observer-drawer")
            .resizable(true)
            .default_height(228.0)
            .min_height(150.0)
            .max_height(420.0)
            .frame(
                egui::Frame::new()
                    .fill(INK_900)
                    .stroke(Stroke::new(1.0_f32, bone(35)))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("OBSERVATION DRAWER")
                            .font(theme::mono(9.0))
                            .color(SODIUM),
                    );
                    if let Some(d) = &download {
                        ui.label(
                            RichText::new(format!("·  {}  ·  {}", d.filename, d.id))
                                .font(theme::mono(9.0))
                                .color(BONE_300),
                        );
                    } else {
                        ui.label(
                            RichText::new("·  select Inspect on a download for its segment map")
                                .font(theme::mono(8.5))
                                .color(BONE_500),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::small(ui, "COLLAPSE").clicked() {
                            collapse = true;
                        }
                    });
                });
                ui.add_space(4.0);
                theme::hairline(ui);
                ui.add_space(6.0);
                ui.columns(3, |columns| {
                    columns[0].label(
                        RichText::new("SEGMENT MAP")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                    match &download {
                        Some(d) if !d.segments.is_empty() => {
                            ScrollArea::vertical()
                                .id_salt("drawer-segments")
                                .max_height(150.0)
                                .show(&mut columns[0], |ui| {
                                    for segment in &d.segments {
                                        segment_row(ui, segment);
                                    }
                                });
                        }
                        Some(d) => {
                            columns[0].label(
                                RichText::new(format!(
                                    "{} bytes · {} segment(s) checkpointed",
                                    d.downloaded_bytes,
                                    d.segments.len()
                                ))
                                .font(theme::mono(8.5))
                                .color(BONE_500),
                            );
                        }
                        None => {
                            columns[0].label(
                                RichText::new("No file selected")
                                    .font(theme::mono(8.5))
                                    .color(BONE_500),
                            );
                        }
                    }

                    columns[1].label(
                        RichText::new("RESOLVER / FILE DETAILS")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                    if let Some(d) = &download {
                        kv(&mut columns[1], "Source", d.source.label());
                        if let Some(host) = extract_source_host(&d.url) {
                            kv(&mut columns[1], "Site", &host);
                        }
                        if let Some(added) = format_local_timestamp(&d.created_at) {
                            kv(&mut columns[1], "Added", &added);
                        }
                        if let Some(updated) = format_local_timestamp(&d.updated_at) {
                            kv(&mut columns[1], "Updated", &updated);
                        }
                        kv(&mut columns[1], "Backend", &format!("{:?}", d.backend));
                        kv(
                            &mut columns[1],
                            "Badge",
                            if d.badge.label().is_empty() {
                                "—"
                            } else {
                                d.badge.label()
                            },
                        );
                        kv(&mut columns[1], "Preset", d.preset.as_str());
                        kv(&mut columns[1], "Status", &d.status_text());
                        columns[1]
                            .label(RichText::new(&d.url).font(theme::mono(8.0)).color(BONE_500));
                    } else {
                        columns[1].label(
                            RichText::new("Select a download row to inspect resolver metadata.")
                                .font(theme::mono(8.5))
                                .color(BONE_500),
                        );
                    }

                    columns[2].label(
                        RichText::new("SESSION LOG")
                            .font(theme::mono(8.0))
                            .color(BONE_500),
                    );
                    ScrollArea::vertical()
                        .id_salt("drawer-log")
                        .max_height(112.0)
                        .show(&mut columns[2], |ui| {
                            for entry in &log {
                                log_row(ui, entry);
                            }
                        });
                    columns[2].horizontal(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.export_path)
                                .desired_width(160.0)
                                .font(theme::mono(8.0)),
                        );
                        if theme::small(ui, "EXPORT LOG").clicked() {
                            export = true;
                        }
                    });
                });
            });

        if export {
            let path = PathBuf::from(self.export_path.trim());
            if !path.as_os_str().is_empty() {
                self.dispatch(UiCommand::ExportLog(path));
            }
        }
        if collapse {
            self.drawer_open = false;
        }
    }

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        let toasts = self.snapshot.toasts.clone();
        if toasts.is_empty() {
            return;
        }
        let mut dismiss = false;
        let mut navigate_to: Option<View> = None;
        egui::Area::new(egui::Id::new("observer-toasts"))
            .anchor(Align2::RIGHT_TOP, [-16.0, 56.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(INK_800)
                    .stroke(Stroke::new(1.0_f32, SODIUM))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_max_width(320.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("NOTIFICATIONS")
                                    .font(theme::mono(8.0))
                                    .color(SODIUM),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::small(ui, "DISMISS").clicked() {
                                    dismiss = true;
                                }
                            });
                        });
                        for (idx, toast) in toasts.iter().enumerate() {
                            ui.separator();
                            if let Some(target_view) = toast.target_view {
                                let item_id = ui.id().with(("toast-item", idx));
                                let inner = egui::Frame::new()
                                    .fill(INK_850)
                                    .stroke(Stroke::new(1.0_f32, bone(25)))
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.set_min_width(284.0);
                                        ui.label(
                                            RichText::new(&toast.title)
                                                .font(theme::ui_font(12.0))
                                                .color(if toast.is_error { BLOOD } else { BONE_100 }),
                                        );
                                        ui.label(
                                            RichText::new(&toast.body)
                                                .font(theme::mono(8.5))
                                                .color(BONE_300),
                                        );
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(format!(
                                                "OPEN {}  →",
                                                target_view.title().to_ascii_uppercase()
                                            ))
                                            .font(theme::mono(8.0))
                                            .color(SODIUM),
                                        );
                                    });
                                let response = ui
                                    .interact(inner.response.rect, item_id, Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if response.hovered() {
                                    ui.painter().rect_filled(
                                        inner.response.rect,
                                        CornerRadius::ZERO,
                                        alpha(SODIUM, 18),
                                    );
                                    ui.painter().rect_stroke(
                                        inner.response.rect,
                                        CornerRadius::ZERO,
                                        Stroke::new(1.0_f32, SODIUM),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                if response.clicked() {
                                    navigate_to = Some(target_view);
                                    dismiss = true;
                                }
                            } else {
                                ui.label(
                                    RichText::new(&toast.title)
                                        .font(theme::ui_font(12.0))
                                        .color(if toast.is_error { BLOOD } else { BONE_100 }),
                                );
                                ui.label(
                                    RichText::new(&toast.body)
                                        .font(theme::mono(8.5))
                                        .color(BONE_300),
                                );
                            }
                        }
                    });
            });
        if let Some(view) = navigate_to {
            self.view = view;
        }
        if dismiss {
            self.dispatch(UiCommand::ClearToasts);
        }
    }

    fn poll_live(&mut self, ctx: &egui::Context) {
        let Some(coordinator) = self.coordinator.as_mut() else {
            return;
        };
        if let Some(snapshot) = coordinator.try_recv_snapshot() {
            self.snapshot = snapshot;
        }
        if let Some(view) = tray::take_pending_view() {
            self.view = view;
        }
        if coordinator.take_focus_grabber_request() {
            self.view = View::Grabber;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if coordinator.take_focus_window_request() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // Fallback tray event drain (live Windows tray handles actions directly on its thread).
        for action in tray::poll_tray_actions() {
            match action {
                TrayAction::Open => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::OpenCompleted => {
                    self.view = View::Completed;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::PauseAll => self.dispatch(UiCommand::PauseAll),
                TrayAction::ResumeAll => self.dispatch(UiCommand::ResumeAll),
                TrayAction::Quit => {
                    self.force_quit = true;
                    if let Some(mut handle) = self.coordinator.take() {
                        handle.shutdown();
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
        }

        // Hide cleanly to the system tray on close when background mode is enabled
        // or while transfers are still active.
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        let active = self.snapshot.engine_state == EngineState::Active;
        if close_requested
            && !self.force_quit
            && tray::is_tray_installed()
            && (self.snapshot.settings.minimize_to_tray_on_close || active)
        {
            let already_notified = self
                .tray_notified_shared
                .as_ref()
                .map(|flag| flag.swap(true, Ordering::SeqCst))
                .unwrap_or_else(|| {
                    let prev = self.minimized_to_tray_notified;
                    self.minimized_to_tray_notified = true;
                    prev
                });
            if !already_notified {
                let body = if active {
                    "Active downloads continue quietly in the background"
                } else {
                    "Running in the background — right-click the tray icon to quit"
                };
                self.dispatch(UiCommand::Notify {
                    title: format!("{} minimized to tray", branding::APP_NAME),
                    body: body.to_string(),
                    is_error: false,
                });
            }
            if self.coordinator_return.is_some() {
                // Let eframe close and destroy the window completely so ControlFlow::Poll
                // cannot spin while hidden; Drop hands the live CoordinatorHandle back.
                self.stay_in_tray.store(true, Ordering::SeqCst);
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            tray::schedule_memory_trim_when_hidden();
            return;
        }

        // Global Ctrl+V paste (when no text input owns focus) stages links directly into Grabber.
        if !ctx.wants_keyboard_input() {
            let pasted_texts: Vec<String> = ctx.input(|input| {
                input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::Paste(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect()
            });
            for text in pasted_texts {
                let urls = extract_http_urls(&text);
                if !urls.is_empty() {
                    self.dispatch(UiCommand::AddLinks(urls.join("\n")));
                    self.view = View::Grabber;
                }
            }
        }

        // Drag-and-drop link files (.url / .txt) onto the window.
        let dropped = ctx.input(|input| input.raw.dropped_files.clone());
        if !dropped.is_empty() {
            let mut dropped_urls = Vec::new();
            for file in dropped {
                if let Some(path) = file.path {
                    if let Ok(meta) = std::fs::metadata(&path) {
                        if meta.len() <= 256 * 1024 {
                            if let Ok(text) = std::fs::read_to_string(&path) {
                                dropped_urls.extend(extract_http_urls(&text));
                            }
                        }
                    }
                }
            }
            if !dropped_urls.is_empty() {
                self.dispatch(UiCommand::AddLinks(dropped_urls.join("\n")));
                self.view = View::Grabber;
            }
        }

        // Opt-in clipboard watching (strictly off by default; seeds current contents on enable).
        if self.snapshot.settings.clipboard_watch {
            let due = self
                .last_clipboard_poll
                .map(|ts| ts.elapsed() >= Duration::from_millis(600))
                .unwrap_or(true);
            if due {
                self.last_clipboard_poll = Some(Instant::now());
                if let Ok(mut clipboard) = arboard::Clipboard::new() {
                    if let Ok(text) = clipboard.get_text() {
                        if !self.clipboard_seeded {
                            // Seed current clipboard content so toggling watch ON does not grab stale links.
                            let _ = self.clipboard_filter.accept_new(&text);
                            self.clipboard_seeded = true;
                        } else {
                            let fresh = self.clipboard_filter.accept_new(&text);
                            if !fresh.is_empty() {
                                self.dispatch(UiCommand::AddLinks(fresh.join("\n")));
                                self.view = View::Grabber;
                            }
                        }
                    }
                }
            }
        } else if self.clipboard_seeded {
            self.clipboard_seeded = false;
            self.clipboard_filter.clear();
            self.last_clipboard_poll = None;
        }

        // Event-driven repaints: Coordinator::emit() calls request_repaint_if_visible(),
        // so when idle (and clipboard_watch is off) eframe sleeps at 0% CPU.
        if self.snapshot.settings.clipboard_watch {
            ctx.request_repaint_after(Duration::from_millis(750));
        }
    }
}

impl Drop for ObserverApp {
    fn drop(&mut self) {
        if let Some(mut coordinator) = self.coordinator.take() {
            if self.stay_in_tray.load(Ordering::SeqCst) {
                if let Some(slot) = self.coordinator_return.as_ref() {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(coordinator);
                        return;
                    }
                }
            }
            coordinator.shutdown();
        }
    }
}

impl eframe::App for ObserverApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_live(ctx);
        self.draw(ctx);
    }
}

// ---------------------------------------------------------------------------
// Widgets & helpers
// ---------------------------------------------------------------------------

fn footer_button(ui: &mut Ui, label: &str, active: bool) -> bool {
    let font = theme::mono(8.5);
    let measure = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font.clone(), BONE_300));
    let size = Vec2::new(measure.size().x + 16.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    let (fill, border, fg) = if active {
        (INK_800, SODIUM, SODIUM)
    } else if hovered {
        (INK_700, SODIUM, SODIUM)
    } else {
        (INK_850, bone(40), BONE_300)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(0),
        fill,
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font, fg));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, fg);
    theme::focus_ring(ui, rect, response.has_focus());
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn nav_row(ui: &mut Ui, number: &str, title: &str, count: usize, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
    let hovered = response.hovered();
    let fill = if selected {
        INK_800
    } else if hovered {
        INK_850
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(0), fill);
    if selected {
        let bar = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
        painter.rect_filled(bar, CornerRadius::same(0), SODIUM);
    }
    painter.text(
        egui::Pos2::new(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        number,
        theme::mono(8.5),
        if selected { SODIUM } else { BONE_500 },
    );
    painter.text(
        egui::Pos2::new(rect.left() + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        theme::ui_font(12.5),
        if selected { BONE_100 } else { BONE_300 },
    );
    if count > 0 {
        painter.text(
            egui::Pos2::new(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            count.to_string(),
            theme::mono(9.0),
            if selected { SODIUM } else { BONE_500 },
        );
    }
    response
}

fn tag(
    ui: &mut Ui,
    width: f32,
    height: f32,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    theme::paint_tag(ui.painter(), rect, text, fg, bg, border);
}

fn badge_color(badge: Badge) -> Color32 {
    match badge {
        Badge::None => BONE_500,
        Badge::Online => VERDIGRIS,
        Badge::Offline | Badge::Unsupported => BLOOD,
        Badge::LoginRequired | Badge::CaptchaRequired | Badge::RateLimited | Badge::Checking => {
            SODIUM
        }
    }
}

fn state_color(state: DownloadState) -> Color32 {
    match state {
        DownloadState::Completed => VERDIGRIS,
        DownloadState::Downloading | DownloadState::Extracting => SODIUM,
        DownloadState::Queued | DownloadState::Grabbed => BONE_300,
        DownloadState::Paused | DownloadState::PausedQuota => SODIUM,
        DownloadState::PasswordNeeded => YELLOW,
        DownloadState::Failed => BLOOD,
    }
}

fn empty_state(ui: &mut Ui, title: &str, body: &str) {
    theme::card_frame().show(ui, |ui| {
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(title)
                    .font(theme::display(20.0))
                    .color(BONE_300),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(body)
                    .font(theme::ui_font(11.5))
                    .color(BONE_500),
            );
        });
        ui.add_space(18.0);
    });
}

fn settings_section(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    ui.label(RichText::new(title).font(theme::mono(9.0)).color(SODIUM));
    ui.add_space(4.0);
    theme::card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        body(ui);
    });
}

fn kv(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).font(theme::mono(8.0)).color(BONE_500));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(theme::elide(value, 54))
                    .font(theme::mono(8.5))
                    .color(BONE_300),
            );
        });
    });
}

fn setting_drag_u32(
    ui: &mut Ui,
    label: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .font(theme::ui_font(11.5))
                .color(BONE_300),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(egui::DragValue::new(value).speed(1).range(range))
                .changed()
            {
                changed = true;
            }
        });
    });
    changed
}

fn tool_row(ui: &mut Ui, name: &str, summary: &str, available: bool) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("● {name}"))
                .font(theme::mono(9.5))
                .color(if available { VERDIGRIS } else { BONE_500 }),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = ui.label(
                RichText::new(theme::elide(summary, 74))
                    .font(theme::mono(8.5))
                    .color(if available { BONE_300 } else { BONE_500 }),
            );
            if summary.chars().count() > 74 {
                label.on_hover_text(summary);
            }
        });
    });
}

fn segment_row(ui: &mut Ui, segment: &SegmentState) {
    let length = segment
        .end_byte
        .saturating_sub(segment.start_byte)
        .saturating_add(1)
        .max(1);
    let progress = (segment.downloaded_bytes as f32 / length as f32).clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("S{:02}", segment.index + 1))
                .font(theme::mono(8.0))
                .color(BONE_500),
        );
        theme::segmented_bar(
            ui,
            120.0,
            progress,
            if segment.done { VERDIGRIS } else { SODIUM },
        );
        ui.label(
            RichText::new(format!(
                "{} / {}",
                format_bytes(segment.downloaded_bytes),
                format_bytes(length)
            ))
            .font(theme::mono(7.5))
            .color(BONE_300),
        );
    });
}

fn log_row(ui: &mut Ui, entry: &LogEntry) {
    let color = match entry.level {
        LogLevel::Info => BONE_300,
        LogLevel::Warn => SODIUM,
        LogLevel::Error => BLOOD,
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(&entry.timestamp)
                .font(theme::mono(7.5))
                .color(BONE_500),
        );
        ui.label(
            RichText::new(&entry.message)
                .font(theme::mono(7.5))
                .color(color),
        );
    });
}

// ---------------------------------------------------------------------------
// Mega folder tree
// ---------------------------------------------------------------------------

#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<DownloadView>,
}

impl DirNode {
    fn insert(&mut self, download: &DownloadView) {
        let parts: Vec<&str> = download
            .filename
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .collect();
        if parts.len() <= 1 {
            self.files.push(download.clone());
            return;
        }
        let mut node = self;
        for dir in &parts[..parts.len() - 1] {
            node = node.dirs.entry((*dir).to_string()).or_default();
        }
        let mut leaf = download.clone();
        leaf.filename = parts[parts.len() - 1].to_string();
        node.files.push(leaf);
    }

    fn render(&self, app: &mut ObserverApp, ui: &mut Ui, package_id: PackageId, depth: usize) {
        for (name, child) in &self.dirs {
            let header_id = egui::Id::new(("grabber-dir", package_id.0, depth, name.as_str()));
            let ids = child.all_ids();
            let all_selected = child.all_selected();
            let any_selected = child.any_selected();
            let mut toggle: Option<(Vec<DownloadId>, bool)> = None;
            let state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                header_id,
                true,
            );
            state
                .show_header(ui, |ui| {
                    let mut checked = all_selected;
                    if ui
                        .add(
                            egui::Checkbox::new(&mut checked, "")
                                .indeterminate(any_selected && !all_selected),
                        )
                        .changed()
                    {
                        toggle = Some((ids, checked));
                    }
                    ui.label(
                        RichText::new(format!("{}/  ({} file(s))", name, child.count_files()))
                            .font(theme::mono(9.5))
                            .color(SODIUM),
                    );
                })
                .body(|ui| {
                    child.render(app, ui, package_id, depth + 1);
                });
            if let Some((download_ids, selected)) = toggle {
                app.dispatch(UiCommand::SetDownloadsSelected {
                    download_ids,
                    selected,
                });
            }
        }
        for file in &self.files {
            app.draw_grabber_file(ui, file, package_id, depth);
        }
    }

    fn count_files(&self) -> usize {
        self.files.len() + self.dirs.values().map(DirNode::count_files).sum::<usize>()
    }

    fn all_ids(&self) -> Vec<DownloadId> {
        let mut ids: Vec<DownloadId> = self.files.iter().map(|file| file.id).collect();
        for child in self.dirs.values() {
            ids.extend(child.all_ids());
        }
        ids
    }

    fn all_selected(&self) -> bool {
        if self.files.is_empty() && self.dirs.is_empty() {
            return false;
        }
        self.files.iter().all(|file| file.selected)
            && self.dirs.values().all(DirNode::all_selected)
    }

    fn any_selected(&self) -> bool {
        self.files.iter().any(|file| file.selected)
            || self.dirs.values().any(DirNode::any_selected)
    }
}

// ---------------------------------------------------------------------------
// Clipboard context menus & small helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddLinksMenuAction {
    Paste,
    PasteAndStage,
    Copy,
    Clear,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextMenuAction {
    Paste,
    Clear,
}

fn style_context_menu(ui: &mut Ui) {
    ui.set_min_width(148.0);
    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
    ui.spacing_mut().button_padding = Vec2::new(10.0, 5.0);
    let visuals = ui.visuals_mut();
    visuals.widgets.inactive.bg_fill = INK_850;
    visuals.widgets.inactive.weak_bg_fill = INK_850;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, bone(30));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, BONE_100);
    visuals.widgets.hovered.bg_fill = INK_700;
    visuals.widgets.hovered.weak_bg_fill = INK_700;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, SODIUM);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, SODIUM);
    visuals.widgets.active.bg_fill = SODIUM;
    visuals.widgets.active.weak_bg_fill = SODIUM;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, SODIUM);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, INK_950);
}

fn menu_item(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let text = RichText::new(label)
        .font(theme::mono(9.5))
        .color(if enabled { BONE_100 } else { BONE_700 });
    let clicked = ui
        .add_enabled(
            enabled,
            egui::Button::new(text).min_size(Vec2::new(136.0, 24.0)),
        )
        .clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn add_links_context_menu(ui: &mut Ui, has_text: bool, action: &mut Option<AddLinksMenuAction>) {
    style_context_menu(ui);
    if menu_item(ui, "Paste", true) {
        *action = Some(AddLinksMenuAction::Paste);
    }
    if menu_item(ui, "Paste & Stage", true) {
        *action = Some(AddLinksMenuAction::PasteAndStage);
    }
    if menu_item(ui, "Copy", has_text) {
        *action = Some(AddLinksMenuAction::Copy);
    }
    if menu_item(ui, "Clear", has_text) {
        *action = Some(AddLinksMenuAction::Clear);
    }
}

fn single_line_context_menu(ui: &mut Ui, has_text: bool, action: &mut Option<TextMenuAction>) {
    style_context_menu(ui);
    if menu_item(ui, "Paste", true) {
        *action = Some(TextMenuAction::Paste);
    }
    if menu_item(ui, "Clear", has_text) {
        *action = Some(TextMenuAction::Clear);
    }
}

fn read_clipboard_nonempty() -> Option<String> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let text = clipboard.get_text().ok()?;
    (!text.trim().is_empty()).then_some(text)
}

fn write_clipboard_text(text: &str) -> bool {
    arboard::Clipboard::new()
        .ok()
        .is_some_and(|mut clipboard| clipboard.set_text(text.to_string()).is_ok())
}

fn append_clipboard_text(dest: &mut String, text: &str) {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim_end_matches('\n');
    if trimmed.trim().is_empty() {
        return;
    }
    if !dest.is_empty() && !dest.ends_with('\n') {
        dest.push('\n');
    }
    dest.push_str(trimmed);
}

fn normalize_single_line(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .trim()
        .to_string()
}

fn normalize_pasted_password(text: &str) -> String {
    text.chars().filter(|ch| *ch != '\r' && *ch != '\n').collect()
}

fn leaf_display_name(filename: &str) -> &str {
    filename
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(filename)
}

fn download_matches_filter(download: &DownloadView, filter: &str) -> bool {
    let needle = filter.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    download.filename.to_lowercase().contains(&needle)
}

fn package_matches_query(pkg: &PackageView, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    if pkg.name.to_lowercase().contains(&needle)
        || pkg.dest_dir.to_string_lossy().to_lowercase().contains(&needle)
        || pkg
            .category_label
            .as_deref()
            .is_some_and(|c| c.to_lowercase().contains(&needle))
    {
        return true;
    }
    pkg.downloads.iter().any(|dl| {
        dl.filename.to_lowercase().contains(&needle)
            || dl.url.to_lowercase().contains(&needle)
            || extract_source_host(&dl.url).is_some_and(|h| h.contains(&needle))
    })
}

fn downloads_package_matches(pkg: &PackageView, query: &str, filter: DownloadsFilter) -> bool {
    if !package_matches_query(pkg, query) {
        return false;
    }
    match filter {
        DownloadsFilter::All => true,
        DownloadsFilter::Active => pkg.downloads.iter().any(DownloadView::is_active),
        DownloadsFilter::Paused => pkg
            .downloads
            .iter()
            .any(|d| matches!(d.state, DownloadState::Paused | DownloadState::PausedQuota)),
        DownloadsFilter::Failed => pkg
            .downloads
            .iter()
            .any(|d| matches!(d.state, DownloadState::Failed | DownloadState::PasswordNeeded)),
    }
}

fn completed_package_matches(
    pkg: &PackageView,
    query: &str,
    source_filter: CompletedSourceFilter,
) -> bool {
    if !package_matches_query(pkg, query) {
        return false;
    }
    match source_filter {
        CompletedSourceFilter::All => true,
        CompletedSourceFilter::Direct => pkg.source == SourceKind::Direct,
        CompletedSourceFilter::Hoster => pkg.source == SourceKind::Hoster,
        CompletedSourceFilter::Mega => {
            matches!(pkg.source, SourceKind::MegaFile | SourceKind::MegaFolder)
        }
        CompletedSourceFilter::Video => pkg.source == SourceKind::Video,
    }
}

fn dynamic_tag(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, border: Color32) {
    let width = ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), theme::mono(8.5), fg)
            .size()
            .x
    }) + 16.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    theme::paint_tag(ui.painter(), rect, text, fg, bg, border);
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    fn sample_pkg(source: SourceKind, state: DownloadState, url: &str) -> PackageView {
        PackageView {
            id: PackageId(1),
            name: "Release Bundle".into(),
            dest_dir: PathBuf::from(r"C:\Downloads\Compressed"),
            auto_extract: true,
            source,
            badge: Badge::Online,
            extraction_note: None,
            custom_dest_dir: false,
            category_label: Some("Compressed".into()),
            created_at: "2026-12-21T10:00:00Z".into(),
            updated_at: "2026-12-21T10:05:00Z".into(),
            downloads: vec![DownloadView {
                id: DownloadId(1),
                package_id: PackageId(1),
                filename: "ObserverDL.zip".into(),
                url: url.into(),
                backend: BackendKind::HttpSegmented,
                state,
                total_bytes: Some(1024),
                downloaded_bytes: 512,
                bytes_per_sec: 128,
                segments: Vec::new(),
                error: None,
                badge: Badge::Online,
                source,
                preset: YtDlpPreset::Best,
                available_presets: Vec::new(),
                status_note: None,
                selected: true,
                created_at: "2026-12-21T10:00:00Z".into(),
                updated_at: "2026-12-21T10:05:00Z".into(),
            }],
        }
    }

    #[test]
    fn downloads_search_and_state_filter_match_expected_fields() {
        let pkg = sample_pkg(
            SourceKind::Direct,
            DownloadState::PausedQuota,
            "https://www.github.com/Crvzs/ObserverDL/releases/v0.2.1",
        );
        assert!(downloads_package_matches(&pkg, "", DownloadsFilter::All));
        assert!(downloads_package_matches(&pkg, "observer", DownloadsFilter::Paused));
        assert!(downloads_package_matches(&pkg, "github.com", DownloadsFilter::Paused));
        assert!(downloads_package_matches(&pkg, "compressed", DownloadsFilter::All));
        assert!(!downloads_package_matches(&pkg, "github.com", DownloadsFilter::Active));
        assert!(!downloads_package_matches(&pkg, "nonexistent", DownloadsFilter::All));
    }

    #[test]
    fn completed_source_filter_groups_mega_variants() {
        let mega_folder = sample_pkg(
            SourceKind::MegaFolder,
            DownloadState::Completed,
            "https://mega.nz/folder/abc#key",
        );
        let mega_file = sample_pkg(
            SourceKind::MegaFile,
            DownloadState::Completed,
            "https://mega.nz/file/abc#key",
        );
        let video = sample_pkg(
            SourceKind::Video,
            DownloadState::Completed,
            "https://www.youtube.com/watch?v=123",
        );
        assert!(completed_package_matches(&mega_folder, "mega.nz", CompletedSourceFilter::Mega));
        assert!(completed_package_matches(&mega_file, "", CompletedSourceFilter::Mega));
        assert!(!completed_package_matches(&video, "", CompletedSourceFilter::Mega));
        assert!(completed_package_matches(&video, "youtube.com", CompletedSourceFilter::Video));
    }
}
