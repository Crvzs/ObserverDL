//! User settings schema, privacy-preserving defaults, and atomic persistence.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Deserializer, Serialize};

const DEFAULT_MAX_CONNECTIONS_PER_FILE: u32 = 8;
const DEFAULT_MIN_SPLIT_BYTES: u64 = 1_048_576;

fn default_max_connections_per_file() -> u32 {
    DEFAULT_MAX_CONNECTIONS_PER_FILE
}

fn default_min_split_bytes() -> u64 {
    DEFAULT_MIN_SPLIT_BYTES
}

fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("downloads"))
}

fn default_true() -> bool {
    true
}

/// File-type categories used to automatically sort downloads into per-category folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CategoryKind {
    Compressed,
    Videos,
    Music,
    Photos,
    Programs,
    Documents,
}

impl CategoryKind {
    /// Every category in display order.
    pub const ALL: [CategoryKind; 6] = [
        Self::Compressed,
        Self::Videos,
        Self::Music,
        Self::Photos,
        Self::Programs,
        Self::Documents,
    ];

    /// Display/folder name for the category.
    pub fn label(self) -> &'static str {
        match self {
            Self::Compressed => "Compressed",
            Self::Videos => "Videos",
            Self::Music => "Music",
            Self::Photos => "Photos",
            Self::Programs => "Programs",
            Self::Documents => "Documents",
        }
    }

    /// Lowercase file extensions routed to this category.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Compressed => &[
                "zip", "7z", "rar", "tar", "gz", "bz2", "xz", "zst", "iso", "cab", "tgz",
            ],
            Self::Videos => &[
                "mp4", "mkv", "webm", "mov", "avi", "flv", "wmv", "m4v", "ts", "mpg", "mpeg",
            ],
            Self::Music => &[
                "mp3", "flac", "wav", "ogg", "m4a", "aac", "opus", "wma", "alac",
            ],
            Self::Photos => &[
                "jpg", "jpeg", "png", "webp", "gif", "bmp", "svg", "avif", "tiff", "tif", "ico",
                "heic", "psd",
            ],
            Self::Programs => &["exe", "msi", "msix", "appx", "bat", "ps1", "dll", "apk"],
            Self::Documents => &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "csv", "epub",
                "rtf", "odt",
            ],
        }
    }

    /// Compact extension hint rendered beside the category in Settings.
    pub fn extensions_hint(self) -> &'static str {
        match self {
            Self::Compressed => "zip · 7z · rar · tar · gz · iso",
            Self::Videos => "mp4 · mkv · webm · mov · avi · m4v",
            Self::Music => "mp3 · flac · wav · ogg · m4a · aac",
            Self::Photos => "jpg · png · webp · gif · bmp · svg",
            Self::Programs => "exe · msi · msix · bat · dll · apk",
            Self::Documents => "pdf · docx · xlsx · txt · md · csv",
        }
    }
}

/// Per-category destination folders for automatic download sorting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CategoryFolders {
    pub compressed: PathBuf,
    pub videos: PathBuf,
    pub music: PathBuf,
    pub photos: PathBuf,
    pub programs: PathBuf,
    pub documents: PathBuf,
}

impl CategoryFolders {
    /// Builds the default `<base>\<Category>` folder layout for `base`.
    pub fn for_base_dir(base: &Path) -> Self {
        Self {
            compressed: base.join(CategoryKind::Compressed.label()),
            videos: base.join(CategoryKind::Videos.label()),
            music: base.join(CategoryKind::Music.label()),
            photos: base.join(CategoryKind::Photos.label()),
            programs: base.join(CategoryKind::Programs.label()),
            documents: base.join(CategoryKind::Documents.label()),
        }
    }

    /// Borrows the folder configured for `kind`.
    pub fn path(&self, kind: CategoryKind) -> &Path {
        match kind {
            CategoryKind::Compressed => &self.compressed,
            CategoryKind::Videos => &self.videos,
            CategoryKind::Music => &self.music,
            CategoryKind::Photos => &self.photos,
            CategoryKind::Programs => &self.programs,
            CategoryKind::Documents => &self.documents,
        }
    }

    /// Mutably borrows the folder configured for `kind`.
    pub fn path_mut(&mut self, kind: CategoryKind) -> &mut PathBuf {
        match kind {
            CategoryKind::Compressed => &mut self.compressed,
            CategoryKind::Videos => &mut self.videos,
            CategoryKind::Music => &mut self.music,
            CategoryKind::Photos => &mut self.photos,
            CategoryKind::Programs => &mut self.programs,
            CategoryKind::Documents => &mut self.documents,
        }
    }

    /// Resets every category folder to `<base>\<Category>`.
    pub fn reset_to_base(&mut self, base: &Path) {
        *self = Self::for_base_dir(base);
    }

    /// Moves category folders that still equal `<old_base>\<Category>` to follow `new_base`,
    /// preserving any folder the user explicitly customized.
    pub fn migrate_default_paths(&mut self, old_base: &Path, new_base: &Path) {
        if old_base == new_base {
            return;
        }
        for kind in CategoryKind::ALL {
            let old_default = old_base.join(kind.label());
            let slot = self.path_mut(kind);
            if *slot == old_default {
                *slot = new_base.join(kind.label());
            }
        }
    }
}

impl Default for CategoryFolders {
    fn default() -> Self {
        Self::for_base_dir(&default_download_dir())
    }
}

/// Application settings persisted as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    /// Maximum concurrent range connections per download task.
    pub max_connections_per_file: u32,
    /// Minimum byte size required before splitting a download into multiple ranges.
    pub min_split_bytes: u64,
    /// Optional global download bandwidth cap in bytes per second.
    pub global_speed_limit_bps: Option<u64>,
    /// Default target directory for completed downloads.
    pub default_download_dir: PathBuf,
    /// Whether to automatically sort downloads into category folders by file type.
    pub auto_sort_by_category: bool,
    /// Per-category destination folders used when `auto_sort_by_category` is enabled.
    pub category_folders: CategoryFolders,
    /// Whether to automatically check for updates on startup (disabled by default for privacy).
    pub auto_check_updates: bool,
    /// Whether to watch the system clipboard for URLs (disabled by default for privacy).
    pub clipboard_watch: bool,
    /// Whether closing the main window hides ObserverDL to the system tray (default on).
    pub minimize_to_tray_on_close: bool,
    /// Whether to launch ObserverDL minimized on Windows startup via HKCU Run (default off).
    pub launch_on_startup: bool,
    /// Whether to show a confirmation dialog for browser-caught downloads before starting.
    pub confirm_browser_downloads: bool,
    /// Whether to automatically extract supported archive downloads.
    pub auto_extract_archives: bool,
    /// Whether to remove archive files after successful extraction.
    pub delete_archives_after_extract: bool,
    /// Whether to route direct HTTP downloads through the configured proxy pool.
    pub proxy_pool_apply_to_http: bool,
    /// DPAPI-protected Base64 proxy URIs.
    pub encrypted_proxies: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let default_dir = default_download_dir();
        let category_folders = CategoryFolders::for_base_dir(&default_dir);
        Self {
            max_connections_per_file: DEFAULT_MAX_CONNECTIONS_PER_FILE,
            min_split_bytes: DEFAULT_MIN_SPLIT_BYTES,
            global_speed_limit_bps: None,
            default_download_dir: default_dir,
            auto_sort_by_category: true,
            category_folders,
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
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CategoryFoldersRaw {
    compressed: Option<PathBuf>,
    videos: Option<PathBuf>,
    music: Option<PathBuf>,
    photos: Option<PathBuf>,
    programs: Option<PathBuf>,
    documents: Option<PathBuf>,
}

#[derive(Deserialize)]
struct SettingsRaw {
    #[serde(default = "default_max_connections_per_file")]
    max_connections_per_file: u32,
    #[serde(default = "default_min_split_bytes")]
    min_split_bytes: u64,
    #[serde(default)]
    global_speed_limit_bps: Option<u64>,
    #[serde(default = "default_download_dir")]
    default_download_dir: PathBuf,
    #[serde(default = "default_true")]
    auto_sort_by_category: bool,
    #[serde(default)]
    category_folders: Option<CategoryFoldersRaw>,
    #[serde(default)]
    auto_check_updates: bool,
    #[serde(default)]
    clipboard_watch: bool,
    #[serde(default = "default_true")]
    minimize_to_tray_on_close: bool,
    #[serde(default)]
    launch_on_startup: bool,
    #[serde(default = "default_true")]
    confirm_browser_downloads: bool,
    #[serde(default = "default_true")]
    auto_extract_archives: bool,
    #[serde(default)]
    delete_archives_after_extract: bool,
    #[serde(default)]
    proxy_pool_apply_to_http: bool,
    #[serde(default)]
    encrypted_proxies: Vec<String>,
}

impl<'de> Deserialize<'de> for Settings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = SettingsRaw::deserialize(deserializer)?;
        let base = raw.default_download_dir;
        let mut category_folders = CategoryFolders::for_base_dir(&base);
        if let Some(folders) = raw.category_folders {
            if let Some(path) = folders.compressed {
                category_folders.compressed = path;
            }
            if let Some(path) = folders.videos {
                category_folders.videos = path;
            }
            if let Some(path) = folders.music {
                category_folders.music = path;
            }
            if let Some(path) = folders.photos {
                category_folders.photos = path;
            }
            if let Some(path) = folders.programs {
                category_folders.programs = path;
            }
            if let Some(path) = folders.documents {
                category_folders.documents = path;
            }
        }
        Ok(Self {
            max_connections_per_file: raw.max_connections_per_file,
            min_split_bytes: raw.min_split_bytes,
            global_speed_limit_bps: raw.global_speed_limit_bps,
            default_download_dir: base,
            auto_sort_by_category: raw.auto_sort_by_category,
            category_folders,
            auto_check_updates: raw.auto_check_updates,
            clipboard_watch: raw.clipboard_watch,
            minimize_to_tray_on_close: raw.minimize_to_tray_on_close,
            launch_on_startup: raw.launch_on_startup,
            confirm_browser_downloads: raw.confirm_browser_downloads,
            auto_extract_archives: raw.auto_extract_archives,
            delete_archives_after_extract: raw.delete_archives_after_extract,
            proxy_pool_apply_to_http: raw.proxy_pool_apply_to_http,
            encrypted_proxies: raw.encrypted_proxies,
        })
    }
}

fn category_for_filename(filename: &str, is_video: bool) -> Option<CategoryKind> {
    if is_video {
        return Some(CategoryKind::Videos);
    }
    let leaf = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .trim()
        .to_ascii_lowercase();
    let mut parts: Vec<&str> = leaf.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let last = parts.pop()?;
    if last.is_empty() {
        return None;
    }
    if last.bytes().all(|byte| byte.is_ascii_digit()) {
        // Multi-part archive volumes such as `.7z.001`, `.zip.001`, or `.tar.gz.002`.
        let previous = parts.last().copied().unwrap_or("");
        if !previous.is_empty() && CategoryKind::Compressed.extensions().contains(&previous) {
            return Some(CategoryKind::Compressed);
        }
        return None;
    }
    CategoryKind::ALL
        .into_iter()
        .find(|kind| kind.extensions().contains(&last))
}

impl Settings {
    /// Updates `default_download_dir` while migrating any category folders that still
    /// pointed at the old default `<old_base>\<Category>` location.
    pub fn set_default_download_dir(&mut self, new_dir: PathBuf) {
        let old_dir = self.default_download_dir.clone();
        if old_dir == new_dir {
            return;
        }
        self.category_folders
            .migrate_default_paths(&old_dir, &new_dir);
        self.default_download_dir = new_dir;
    }

    /// Resolves the category kind for `filename` (with an explicit video override),
    /// or `None` when auto-sorting is disabled or the extension is unrecognized.
    pub fn resolve_category(&self, filename: &str, is_video: bool) -> Option<CategoryKind> {
        if !self.auto_sort_by_category {
            return None;
        }
        category_for_filename(filename, is_video)
    }

    /// Resolves the destination folder (and category label) for a download filename.
    pub fn resolve_download_dir(
        &self,
        filename: &str,
        is_video: bool,
    ) -> (Option<&'static str>, PathBuf) {
        if !self.auto_sort_by_category {
            return (None, self.default_download_dir.clone());
        }
        match category_for_filename(filename, is_video) {
            Some(kind) => (
                Some(kind.label()),
                self.category_folders.path(kind).to_path_buf(),
            ),
            None => (None, self.default_download_dir.clone()),
        }
    }
    /// Loads settings from `path`, falling back to defaults with a warning if unreadable or corrupt.
    ///
    /// Never deletes or overwrites a damaged settings file.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let raw = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) if err.kind() == ErrorKind::NotFound => return (Self::default(), None),
            Err(err) => {
                return (
                    Self::default(),
                    Some(format!(
                        "Failed to read settings at {}: {err}",
                        path.display()
                    )),
                );
            }
        };

        match serde_json::from_str::<Self>(&raw) {
            Ok(settings) => (settings, None),
            Err(err) => (
                Self::default(),
                Some(format!(
                    "Settings file at {} is invalid JSON and was left untouched: {err}",
                    path.display()
                )),
            ),
        }
    }

    /// Writes settings to a sibling temporary file, flushes to disk, and atomically replaces `path`.
    pub fn save_atomic(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create settings directory {}", parent.display())
                })?;
            }
        }

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("settings.json");
        let tmp_path = path.with_file_name(format!("{file_name}.tmp"));

        let json =
            serde_json::to_string_pretty(self).context("failed to serialize settings to JSON")?;

        {
            let mut file = File::create(&tmp_path).with_context(|| {
                format!("failed to create temp settings file {}", tmp_path.display())
            })?;
            file.write_all(json.as_bytes()).with_context(|| {
                format!("failed to write temp settings file {}", tmp_path.display())
            })?;
            file.flush()?;
            file.sync_all().with_context(|| {
                format!("failed to sync temp settings file {}", tmp_path.display())
            })?;
        }

        if let Err(err) = replace_file_atomically(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }

        Ok(())
    }
}

fn replace_file_atomically(tmp_path: &Path, dst_path: &Path) -> anyhow::Result<()> {
    match std::fs::rename(tmp_path, dst_path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(windows)]
            {
                if dst_path.exists() {
                    let bak_path = dst_path.with_file_name(format!(
                        "{}.bak",
                        dst_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("settings.json")
                    ));
                    let _ = std::fs::remove_file(&bak_path);
                    std::fs::rename(dst_path, &bak_path).with_context(|| {
                        format!(
                            "failed to replace {} (initial rename error: {rename_err})",
                            dst_path.display()
                        )
                    })?;
                    if let Err(install_err) = std::fs::rename(tmp_path, dst_path) {
                        let _ = std::fs::rename(&bak_path, dst_path);
                        return Err(install_err).with_context(|| {
                            format!("failed to install temp settings to {}", dst_path.display())
                        });
                    }
                    let _ = std::fs::remove_file(&bak_path);
                    return Ok(());
                }
            }
            Err(rename_err).with_context(|| {
                format!(
                    "failed to move {} to {}",
                    tmp_path.display(),
                    dst_path.display()
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_save_atomic_overwrites_existing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");

        let first = Settings::default();
        first.save_atomic(&path).unwrap();

        let second = Settings {
            max_connections_per_file: 4,
            clipboard_watch: true,
            minimize_to_tray_on_close: false,
            launch_on_startup: true,
            ..Settings::default()
        };
        second.save_atomic(&path).unwrap();

        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, second);
        assert!(!dir.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn test_partial_json_preserves_custom_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"clipboard_watch": true}"#).unwrap();

        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(loaded.clipboard_watch);
        assert_eq!(loaded.max_connections_per_file, 8);
        assert_eq!(loaded.min_split_bytes, 1_048_576);
        assert!(loaded.auto_extract_archives);
        assert!(loaded.auto_sort_by_category);
        assert!(loaded.minimize_to_tray_on_close);
        assert!(!loaded.launch_on_startup);
        assert!(loaded.confirm_browser_downloads);
        assert_eq!(
            loaded.category_folders,
            CategoryFolders::for_base_dir(&loaded.default_download_dir)
        );
    }

    #[test]
    fn test_confirm_browser_downloads_defaults_true_and_round_trips() {
        let defaults = Settings::default();
        assert!(defaults.confirm_browser_downloads);

        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");

        // Older JSON without the field backfills `true`.
        std::fs::write(&path, r#"{"max_connections_per_file": 6}"#).unwrap();
        let (legacy, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(legacy.confirm_browser_downloads);

        // Explicit `false` persists and reloads cleanly.
        let disabled = Settings {
            confirm_browser_downloads: false,
            ..Settings::default()
        };
        disabled.save_atomic(&path).unwrap();
        let (reloaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(!reloaded.confirm_browser_downloads);
    }

    fn category_settings(base: &Path) -> Settings {
        Settings {
            default_download_dir: base.to_path_buf(),
            category_folders: CategoryFolders::for_base_dir(base),
            ..Settings::default()
        }
    }

    #[test]
    fn test_resolve_download_dir_matches_all_categories_and_fallbacks() {
        let base = std::env::temp_dir().join("observerdl-settings-cats");
        let settings = category_settings(&base);

        let cases: &[(&str, CategoryKind)] = &[
            ("archive.zip", CategoryKind::Compressed),
            ("backup.tar.gz", CategoryKind::Compressed),
            ("movie.mkv", CategoryKind::Videos),
            ("track.flac", CategoryKind::Music),
            ("photo.jpeg", CategoryKind::Photos),
            ("setup.exe", CategoryKind::Programs),
            ("report.pdf", CategoryKind::Documents),
        ];
        for (filename, kind) in cases {
            assert_eq!(
                settings.resolve_download_dir(filename, false),
                (Some(kind.label()), base.join(kind.label())),
                "filename {filename}"
            );
            assert_eq!(settings.resolve_category(filename, false), Some(*kind));
        }

        // Case-insensitive extensions.
        assert_eq!(
            settings.resolve_download_dir("ARCHIVE.ZIP", false),
            (Some("Compressed"), base.join("Compressed"))
        );
        assert_eq!(
            settings.resolve_download_dir("Holiday.PNG", false),
            (Some("Photos"), base.join("Photos"))
        );
        assert_eq!(
            settings.resolve_download_dir("Album.MP3", false),
            (Some("Music"), base.join("Music"))
        );

        // Multi-part archive suffixes route to Compressed.
        for multi in ["backup.7z.001", "bundle.zip.001", "set.part1.rar", "set.part2.rar", "data.tar.gz.002"] {
            assert_eq!(
                settings.resolve_download_dir(multi, false),
                (Some("Compressed"), base.join("Compressed")),
                "multi-part {multi}"
            );
        }

        // Video backend / source override always wins.
        assert_eq!(
            settings.resolve_download_dir("clip.unknown", true),
            (Some("Videos"), base.join("Videos"))
        );
        assert_eq!(
            settings.resolve_download_dir("notes.pdf", true),
            (Some("Videos"), base.join("Videos"))
        );

        // Unmatched extensions / missing extensions / traversal paths fall back to base.
        for unmatched in ["readme.bin", "noextension", "archive.7z.abc", "folder/sub/photo", "file."] {
            assert_eq!(
                settings.resolve_download_dir(unmatched, false),
                (None, base.clone()),
                "unmatched {unmatched}"
            );
            assert_eq!(settings.resolve_category(unmatched, false), None);
        }
        // Nested paths use only the leaf filename for extension matching.
        assert_eq!(
            settings.resolve_download_dir("Season 1/Disc 01/Episode.mkv", false),
            (Some("Videos"), base.join("Videos"))
        );

        // Disabling auto-sorting always returns the plain default directory.
        let mut disabled = settings.clone();
        disabled.auto_sort_by_category = false;
        assert_eq!(
            disabled.resolve_download_dir("archive.zip", false),
            (None, base.clone())
        );
        assert_eq!(
            disabled.resolve_download_dir("clip.bin", true),
            (None, base.clone())
        );
        assert_eq!(disabled.resolve_category("archive.zip", false), None);
    }

    #[test]
    fn test_partial_category_folders_deserialization_fills_omitted_categories() {
        let custom_base = std::env::temp_dir().join("observerdl-custom-incoming");
        let raw = serde_json::json!({
            "default_download_dir": custom_base,
            "category_folders": {
                "photos": std::env::temp_dir().join("observerdl-custom-photos")
            }
        });
        let parsed: Settings = serde_json::from_value(raw).unwrap();
        assert!(parsed.auto_sort_by_category);
        assert_eq!(
            parsed.category_folders.photos,
            std::env::temp_dir().join("observerdl-custom-photos")
        );
        assert_eq!(
            parsed.category_folders.compressed,
            custom_base.join("Compressed")
        );
        assert_eq!(parsed.category_folders.videos, custom_base.join("Videos"));
        assert_eq!(parsed.category_folders.music, custom_base.join("Music"));
        assert_eq!(
            parsed.category_folders.programs,
            custom_base.join("Programs")
        );
        assert_eq!(
            parsed.category_folders.documents,
            custom_base.join("Documents")
        );

        // Direct CategoryFolders partial parse also fills missing entries.
        let folders: CategoryFolders =
            serde_json::from_str(r#"{"videos":"X:\\Video"}"#).unwrap();
        assert_eq!(folders.videos, PathBuf::from(r"X:\Video"));
        assert_eq!(folders.compressed, CategoryFolders::default().compressed);

        // Legacy settings without category_folders derive defaults from their download dir.
        let legacy: Settings = serde_json::from_value(serde_json::json!({
            "default_download_dir": custom_base,
            "auto_sort_by_category": false
        }))
        .unwrap();
        assert!(!legacy.auto_sort_by_category);
        assert_eq!(
            legacy.category_folders,
            CategoryFolders::for_base_dir(&custom_base)
        );
    }

    #[test]
    fn test_changing_default_download_dir_migrates_only_untouched_category_folders() {
        let old_base = std::env::temp_dir().join("observerdl-old-base");
        let new_base = std::env::temp_dir().join("observerdl-new-base");
        let mut settings = category_settings(&old_base);
        let custom_photos = std::env::temp_dir().join("observerdl-my-photos");
        settings.category_folders.photos = custom_photos.clone();

        settings.set_default_download_dir(new_base.clone());
        assert_eq!(settings.default_download_dir, new_base);
        assert_eq!(
            settings.category_folders.compressed,
            new_base.join("Compressed")
        );
        assert_eq!(settings.category_folders.videos, new_base.join("Videos"));
        assert_eq!(settings.category_folders.music, new_base.join("Music"));
        assert_eq!(
            settings.category_folders.programs,
            new_base.join("Programs")
        );
        assert_eq!(
            settings.category_folders.documents,
            new_base.join("Documents")
        );
        assert_eq!(settings.category_folders.photos, custom_photos);

        // migrate_default_paths directly is idempotent once migrated.
        let mut folders = CategoryFolders::for_base_dir(&old_base);
        folders.migrate_default_paths(&old_base, &new_base);
        assert_eq!(folders, CategoryFolders::for_base_dir(&new_base));
        folders.migrate_default_paths(&old_base, &new_base);
        assert_eq!(folders, CategoryFolders::for_base_dir(&new_base));

        folders.reset_to_base(&old_base);
        assert_eq!(folders, CategoryFolders::for_base_dir(&old_base));
    }
}
