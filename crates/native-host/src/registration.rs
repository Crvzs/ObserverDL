//! Unprivileged `HKCU` native-messaging host manifest generation and registration.
//!
//! Every registry write targets `HKEY_CURRENT_USER` only. Tests pass a custom
//! `registry_root` such as `Software\ObserverDLTests\<unique>` so real browser
//! keys are never touched during `cargo test`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use observerdl_core::branding;

/// Deterministic Chromium extension ID derived from `extension/chromium/manifest.json`'s `"key"`.
pub const CHROMIUM_EXTENSION_ID: &str = "hkmpepnonfpmdgmflficndmognnfpkcp";

/// Chrome Web Store Chromium extension ID assigned after the first upload.
///
/// Chrome Web Store rejects uploaded packages that contain a `"key"` field in
/// `manifest.json` and instead assigns a fresh 32-character extension ID. Paste
/// that ID here (and in `installer/observerdl.iss`'s `ChromiumStoreExtensionId`)
/// so the native host manifest allows both the unpacked Developer Mode build
/// and the store-installed build. `None` until the store item exists.
pub const CHROMIUM_STORE_EXTENSION_ID: Option<&str> = Some("bipjbhkefkioggaocjgijjcccjknjhbn");

/// Default registry root under `HKCU`.
pub const DEFAULT_REGISTRY_ROOT: &str = "Software";

/// Manifest file names written inside the host manifest directory.
pub const CHROMIUM_MANIFEST_FILE: &str = "chromium-host.json";
/// Firefox native-messaging host manifest file name.
pub const FIREFOX_MANIFEST_FILE: &str = "firefox-host.json";

/// Browser product registered for native messaging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    /// Google Chrome.
    Chrome,
    /// Microsoft Edge.
    Edge,
    /// Brave Browser.
    Brave,
    /// Mozilla Firefox.
    Firefox,
}

impl BrowserKind {
    /// All supported browsers in display order.
    pub const ALL: [BrowserKind; 4] = [
        BrowserKind::Chrome,
        BrowserKind::Edge,
        BrowserKind::Brave,
        BrowserKind::Firefox,
    ];

    /// Human-readable browser name.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Brave => "Brave",
            Self::Firefox => "Firefox",
        }
    }

    /// Whether this browser consumes a Chromium or Firefox style host manifest.
    pub fn manifest_kind(self) -> ManifestKind {
        match self {
            Self::Chrome | Self::Edge | Self::Brave => ManifestKind::Chromium,
            Self::Firefox => ManifestKind::Firefox,
        }
    }

    /// Browser-specific `HKCU\Software` subkey holding `NativeMessagingHosts`.
    pub fn registry_subkey(self) -> &'static str {
        match self {
            Self::Chrome => r"Google\Chrome\NativeMessagingHosts",
            Self::Edge => r"Microsoft\Edge\NativeMessagingHosts",
            Self::Brave => r"BraveSoftware\Brave-Browser\NativeMessagingHosts",
            Self::Firefox => r"Mozilla\NativeMessagingHosts",
        }
    }
}

/// Native-messaging manifest schema family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestKind {
    /// Chromium `allowed_origins` schema.
    Chromium,
    /// Firefox `allowed_extensions` schema.
    Firefox,
}

/// Registration options; `registry_root` is overridable for isolated tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationOptions {
    /// Absolute path to `observerdl-native-host.exe`.
    pub host_exe: PathBuf,
    /// Directory where the Chromium and Firefox host JSON manifests are written.
    pub manifest_dir: PathBuf,
    /// Registry root under `HKEY_CURRENT_USER` (production: `Software`).
    pub registry_root: String,
}

impl RegistrationOptions {
    /// Creates production-style options rooted at `HKCU\Software`.
    pub fn new(host_exe: impl Into<PathBuf>, manifest_dir: impl Into<PathBuf>) -> Self {
        Self {
            host_exe: host_exe.into(),
            manifest_dir: manifest_dir.into(),
            registry_root: DEFAULT_REGISTRY_ROOT.to_string(),
        }
    }

    /// Overrides the registry root (used by automated tests).
    pub fn with_registry_root(mut self, root: impl Into<String>) -> Self {
        self.registry_root = root.into().trim_matches('\\').to_string();
        self
    }

    /// Builds options pointing beside the current executable.
    pub fn for_current_exe(manifest_dir: impl Into<PathBuf>) -> Self {
        Self::new(default_native_host_exe_path(), manifest_dir)
    }

    /// Full `HKCU` subkey for one browser's native-messaging host entry.
    pub fn registry_key_path(&self, browser: BrowserKind) -> String {
        let root = self.registry_root.trim_matches('\\');
        let suffix = format!(
            r"{}\{}",
            browser.registry_subkey(),
            branding::NATIVE_HOST_NAME
        );
        if root.is_empty() {
            suffix
        } else {
            format!(r"{root}\{suffix}")
        }
    }

    /// Expected manifest file path for `kind`.
    pub fn manifest_path(&self, kind: ManifestKind) -> PathBuf {
        match kind {
            ManifestKind::Chromium => self.manifest_dir.join(CHROMIUM_MANIFEST_FILE),
            ManifestKind::Firefox => self.manifest_dir.join(FIREFOX_MANIFEST_FILE),
        }
    }
}

/// Current-user status of one browser's native-messaging host registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationEntry {
    /// Browser product.
    pub browser: BrowserKind,
    /// Whether the `HKCU` key has a default manifest path value.
    pub registered: bool,
    /// Whether the registry path points to the expected manifest and that manifest
    /// points at the current `observerdl-native-host.exe`.
    pub points_to_expected: bool,
    /// Manifest path currently stored in the registry, if any.
    pub manifest_path: Option<PathBuf>,
}

/// Full live registration status shown in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationStatus {
    /// Native host executable path expected in manifests.
    pub host_exe: PathBuf,
    /// Directory containing the host JSON manifests.
    pub manifest_dir: PathBuf,
    /// Registry root inspected under `HKCU`.
    pub registry_root: String,
    /// Per-browser entries in [`BrowserKind::ALL`] order.
    pub entries: Vec<RegistrationEntry>,
}

impl RegistrationStatus {
    /// True when every browser key exists and points to the current executable.
    pub fn all_registered(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| entry.registered && entry.points_to_expected)
    }

    /// True when at least one browser key is registered.
    pub fn any_registered(&self) -> bool {
        self.entries.iter().any(|entry| entry.registered)
    }

    /// Looks up one browser's status entry.
    pub fn entry(&self, browser: BrowserKind) -> Option<&RegistrationEntry> {
        self.entries.iter().find(|entry| entry.browser == browser)
    }
}

/// Resolves `observerdl-native-host.exe` beside the current executable.
pub fn default_native_host_exe_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
        .join("observerdl-native-host.exe")
}

fn chromium_extension_ids(store_id: Option<&str>) -> Vec<&str> {
    let mut ids = vec![CHROMIUM_EXTENSION_ID];
    if let Some(raw) = store_id {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !ids.iter().any(|id| id.eq_ignore_ascii_case(trimmed)) {
            ids.push(trimmed);
        }
    }
    ids
}

/// Chromium extension IDs allowed to talk to the native host: always the
/// unpacked Developer Mode ID, plus [`CHROMIUM_STORE_EXTENSION_ID`] once set.
pub fn chromium_allowed_extension_ids() -> Vec<&'static str> {
    chromium_extension_ids(CHROMIUM_STORE_EXTENSION_ID)
}

/// Generates the Chromium native-messaging host manifest JSON for one or more
/// extension IDs, trimming blanks and dropping duplicates while preserving order.
pub fn build_chromium_manifest(host_exe: &Path, extension_ids: &[&str]) -> String {
    let mut origins: Vec<String> = Vec::new();
    for raw in extension_ids {
        let id = raw.trim().to_ascii_lowercase();
        if id.is_empty() {
            continue;
        }
        let origin = format!("chrome-extension://{id}/");
        if !origins
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&origin))
        {
            origins.push(origin);
        }
    }
    let value = serde_json::json!({
        "name": branding::NATIVE_HOST_NAME,
        "description": format!("{} browser bridge native messaging host", branding::APP_NAME),
        "path": host_exe.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": origins,
    });
    let mut text = serde_json::to_string_pretty(&value).unwrap_or_default();
    text.push('\n');
    text
}

/// Generates the Chromium native-messaging host manifest JSON for one extension ID.
pub fn chromium_host_manifest_json(host_exe: &Path, extension_id: &str) -> String {
    build_chromium_manifest(host_exe, &[extension_id])
}

/// Generates the Firefox native-messaging host manifest JSON.
pub fn firefox_host_manifest_json(host_exe: &Path, gecko_id: &str) -> String {
    let value = serde_json::json!({
        "name": branding::NATIVE_HOST_NAME,
        "description": format!("{} browser bridge native messaging host", branding::APP_NAME),
        "path": host_exe.to_string_lossy(),
        "type": "stdio",
        "allowed_extensions": [gecko_id],
    });
    let mut text = serde_json::to_string_pretty(&value).unwrap_or_default();
    text.push('\n');
    text
}

fn validate_options(options: &RegistrationOptions) -> anyhow::Result<()> {
    if !options.host_exe.is_absolute() {
        bail!(
            "native host path must be absolute: {}",
            options.host_exe.display()
        );
    }
    if !options.host_exe.is_file() {
        bail!(
            "native host executable not found at {}",
            options.host_exe.display()
        );
    }
    if !options.manifest_dir.is_absolute() {
        bail!(
            "manifest directory must be absolute: {}",
            options.manifest_dir.display()
        );
    }
    Ok(())
}

fn write_manifest_files(options: &RegistrationOptions) -> anyhow::Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(&options.manifest_dir).with_context(|| {
        format!(
            "failed to create native-host manifest directory {}",
            options.manifest_dir.display()
        )
    })?;
    let chromium_path = options.manifest_path(ManifestKind::Chromium);
    let firefox_path = options.manifest_path(ManifestKind::Firefox);
    let chromium_json = build_chromium_manifest(&options.host_exe, &chromium_allowed_extension_ids());
    let firefox_json = firefox_host_manifest_json(&options.host_exe, branding::FIREFOX_EXTENSION_ID);
    std::fs::write(&chromium_path, chromium_json)
        .with_context(|| format!("failed to write {}", chromium_path.display()))?;
    std::fs::write(&firefox_path, firefox_json)
        .with_context(|| format!("failed to write {}", firefox_path.display()))?;
    Ok((chromium_path, firefox_path))
}

/// Writes both host manifests and registers `HKCU` keys for Chrome, Edge, Brave, and Firefox.
pub fn register_host(options: &RegistrationOptions) -> anyhow::Result<RegistrationStatus> {
    validate_options(options)?;
    let (chromium_path, firefox_path) = write_manifest_files(options)?;
    for browser in BrowserKind::ALL {
        let manifest = match browser.manifest_kind() {
            ManifestKind::Chromium => &chromium_path,
            ManifestKind::Firefox => &firefox_path,
        };
        let subkey = options.registry_key_path(browser);
        reg_set_default_string(&subkey, &manifest.to_string_lossy()).with_context(|| {
            format!(
                "failed to register {} native messaging host under HKCU",
                browser.display_name()
            )
        })?;
    }
    Ok(status(options))
}

/// Removes `HKCU` native-messaging keys and deletes both generated manifest files.
pub fn unregister_host(options: &RegistrationOptions) -> anyhow::Result<()> {
    for browser in BrowserKind::ALL {
        let subkey = options.registry_key_path(browser);
        reg_delete_leaf_key(&subkey).with_context(|| {
            format!(
                "failed to remove {} native messaging host from HKCU",
                browser.display_name()
            )
        })?;
    }
    for kind in [ManifestKind::Chromium, ManifestKind::Firefox] {
        let path = options.manifest_path(kind);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("failed to remove {}", path.display()));
            }
        }
    }
    let _ = std::fs::remove_dir(&options.manifest_dir);
    Ok(())
}

/// Reads live registration status without modifying any registry key or file.
pub fn status(options: &RegistrationOptions) -> RegistrationStatus {
    let mut entries = Vec::with_capacity(BrowserKind::ALL.len());
    for browser in BrowserKind::ALL {
        let subkey = options.registry_key_path(browser);
        let stored = reg_get_default_string(&subkey).ok().flatten();
        let manifest_path = stored.map(PathBuf::from);
        let expected = options.manifest_path(browser.manifest_kind());
        let points_to_expected = manifest_path.as_ref().is_some_and(|path| {
            paths_equal(path, &expected) && manifest_points_to_exe(path, &options.host_exe)
        });
        entries.push(RegistrationEntry {
            browser,
            registered: manifest_path.is_some(),
            points_to_expected,
            manifest_path,
        });
    }
    RegistrationStatus {
        host_exe: options.host_exe.clone(),
        manifest_dir: options.manifest_dir.clone(),
        registry_root: options.registry_root.clone(),
        entries,
    }
}

fn manifest_points_to_exe(manifest_path: &Path, host_exe: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(manifest_path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    value
        .get("path")
        .and_then(|path| path.as_str())
        .is_some_and(|path| paths_equal(Path::new(path), host_exe))
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    let normalize = |path: &Path| path.to_string_lossy().replace('/', "\\");
    normalize(left).eq_ignore_ascii_case(&normalize(right))
}

#[cfg(windows)]
fn wide_string(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn reg_set_default_string(subkey: &str, value: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey_w = wide_string(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `subkey_w` is NUL-terminated; `key` is closed before returning.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        bail!("unable to create HKCU key {subkey} (Windows error {status})");
    }
    let value_w = wide_string(value);
    // SAFETY: UTF-16 buffer is valid for `value_w.len() * 2` bytes including NUL.
    let status = unsafe {
        RegSetValueExW(
            key,
            std::ptr::null(),
            0,
            REG_SZ,
            value_w.as_ptr() as *const u8,
            (value_w.len() * 2) as u32,
        )
    };
    // SAFETY: `key` was opened above.
    unsafe {
        RegCloseKey(key);
    }
    if status != ERROR_SUCCESS {
        bail!("unable to write HKCU value for {subkey} (Windows error {status})");
    }
    Ok(())
}

#[cfg(windows)]
fn reg_get_default_string(subkey: &str) -> anyhow::Result<Option<String>> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_SZ, REG_VALUE_TYPE,
    };

    let subkey_w = wide_string(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `subkey_w` is NUL-terminated.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        bail!("unable to open HKCU key {subkey} (Windows error {status})");
    }

    let mut value_type: REG_VALUE_TYPE = 0;
    let mut size = 0u32;
    // SAFETY: querying the value size with a null data pointer is permitted.
    let status = unsafe {
        RegQueryValueExW(
            key,
            std::ptr::null(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        // SAFETY: `key` was opened above.
        unsafe {
            RegCloseKey(key);
        }
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        // SAFETY: `key` was opened above.
        unsafe {
            RegCloseKey(key);
        }
        bail!("unable to query HKCU value for {subkey} (Windows error {status})");
    }
    if value_type != REG_SZ {
        // SAFETY: `key` was opened above.
        unsafe {
            RegCloseKey(key);
        }
        return Ok(None);
    }

    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` has `size` bytes as reported by the previous query.
    let status = unsafe {
        RegQueryValueExW(
            key,
            std::ptr::null(),
            std::ptr::null(),
            &mut value_type,
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    // SAFETY: `key` was opened above.
    unsafe {
        RegCloseKey(key);
    }
    if status != ERROR_SUCCESS {
        bail!("unable to read HKCU value for {subkey} (Windows error {status})");
    }
    let units: Vec<u16> = buffer
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    Ok(Some(String::from_utf16_lossy(&units[..len])))
}

#[cfg(windows)]
fn reg_delete_leaf_key(subkey: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};

    let subkey_w = wide_string(subkey);
    // SAFETY: `subkey_w` is NUL-terminated.
    let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        bail!("unable to delete HKCU key {subkey} (Windows error {status})");
    }
}

/// Recursively deletes a test registry subtree under `HKCU` and then the root key.
///
/// Only intended for tests using a unique `registry_root`; never call this with
/// a production root.
#[cfg(windows)]
pub fn delete_registry_key_tree(subkey: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyW, RegDeleteTreeW, HKEY_CURRENT_USER,
    };

    let subkey_w = wide_string(subkey);
    // SAFETY: `subkey_w` is NUL-terminated.
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
    if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
        bail!("unable to delete test HKCU tree {subkey} (Windows error {status})");
    }
    // SAFETY: deleting the now-empty root key after its subtree is removed.
    let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        bail!("unable to delete test HKCU root {subkey} (Windows error {status})");
    }
}

#[cfg(not(windows))]
fn reg_set_default_string(_subkey: &str, _value: &str) -> anyhow::Result<()> {
    bail!("native-messaging HKCU registration is only supported on Windows")
}

#[cfg(not(windows))]
fn reg_get_default_string(_subkey: &str) -> anyhow::Result<Option<String>> {
    Ok(None)
}

#[cfg(not(windows))]
fn reg_delete_leaf_key(_subkey: &str) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_manifest_json_contains_expected_origin_and_path() {
        let exe = Path::new(r"C:\Users\Alex\AppData\Local\ObserverDL\observerdl-native-host.exe");
        let json = chromium_host_manifest_json(exe, CHROMIUM_EXTENSION_ID);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["name"], branding::NATIVE_HOST_NAME);
        assert_eq!(value["type"], "stdio");
        assert_eq!(value["path"], exe.to_string_lossy().as_ref());
        assert_eq!(
            value["allowed_origins"][0],
            format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/")
        );
        assert_eq!(value["allowed_origins"].as_array().unwrap().len(), 1);
        assert!(value.get("allowed_extensions").is_none());
    }

    #[test]
    fn build_chromium_manifest_supports_single_and_multiple_ids_without_duplicates() {
        let exe = Path::new(r"C:\Apps\ObserverDL\observerdl-native-host.exe");
        let store_id = "abcdefghijklmnopabcdefghijklmnop";

        let single: serde_json::Value =
            serde_json::from_str(&chromium_host_manifest_json(exe, CHROMIUM_EXTENSION_ID)).unwrap();
        assert_eq!(
            single["allowed_origins"],
            serde_json::json!([format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/")])
        );

        let multi: serde_json::Value = serde_json::from_str(&build_chromium_manifest(
            exe,
            &[CHROMIUM_EXTENSION_ID, store_id, CHROMIUM_EXTENSION_ID],
        ))
        .unwrap();
        assert_eq!(
            multi["allowed_origins"],
            serde_json::json!([
                format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{store_id}/")
            ])
        );

        // Case-insensitive duplicates, surrounding whitespace, and blanks are normalized.
        let normalized: serde_json::Value = serde_json::from_str(&build_chromium_manifest(
            exe,
            &[
                "",
                "  ",
                CHROMIUM_EXTENSION_ID,
                &format!("  {}  ", store_id.to_ascii_uppercase()),
                store_id,
            ],
        ))
        .unwrap();
        assert_eq!(
            normalized["allowed_origins"],
            serde_json::json!([
                format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{store_id}/")
            ])
        );
        assert_eq!(normalized["name"], branding::NATIVE_HOST_NAME);
        assert_eq!(normalized["type"], "stdio");
    }

    #[test]
    fn allowed_extension_ids_always_include_developer_id_and_optional_store_id() {
        assert_eq!(chromium_extension_ids(None), vec![CHROMIUM_EXTENSION_ID]);
        assert_eq!(
            chromium_extension_ids(Some("   ")),
            vec![CHROMIUM_EXTENSION_ID]
        );
        let store_id = "abcdefghijklmnopabcdefghijklmnop";
        assert_eq!(
            chromium_extension_ids(Some(store_id)),
            vec![CHROMIUM_EXTENSION_ID, store_id]
        );
        assert_eq!(
            chromium_extension_ids(Some(CHROMIUM_EXTENSION_ID)),
            vec![CHROMIUM_EXTENSION_ID]
        );
        let allowed = chromium_allowed_extension_ids();
        assert!(allowed.contains(&CHROMIUM_EXTENSION_ID));
        if let Some(store) = CHROMIUM_STORE_EXTENSION_ID {
            assert!(allowed.contains(&store));
        }
    }

    #[test]
    fn firefox_manifest_json_contains_gecko_extension() {
        let exe = Path::new(r"C:\Apps\ObserverDL\observerdl-native-host.exe");
        let json = firefox_host_manifest_json(exe, branding::FIREFOX_EXTENSION_ID);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["name"], branding::NATIVE_HOST_NAME);
        assert_eq!(value["type"], "stdio");
        assert_eq!(value["path"], exe.to_string_lossy().as_ref());
        assert_eq!(
            value["allowed_extensions"][0],
            branding::FIREFOX_EXTENSION_ID
        );
        assert!(value.get("allowed_origins").is_none());
    }

    #[test]
    fn registry_key_paths_cover_all_four_browsers_under_custom_root() {
        let options = RegistrationOptions::new(
            PathBuf::from(r"C:\Apps\host.exe"),
            PathBuf::from(r"C:\Apps\manifests"),
        )
        .with_registry_root(r"Software\ObserverDLTests\case");
        for (browser, expected) in [
            (
                BrowserKind::Chrome,
                r"HKCU\Software\ObserverDLTests\case\Google\Chrome\NativeMessagingHosts\xyz.crvzs.observerdl",
            ),
            (
                BrowserKind::Edge,
                r"HKCU\Software\ObserverDLTests\case\Microsoft\Edge\NativeMessagingHosts\xyz.crvzs.observerdl",
            ),
            (
                BrowserKind::Brave,
                r"HKCU\Software\ObserverDLTests\case\BraveSoftware\Brave-Browser\NativeMessagingHosts\xyz.crvzs.observerdl",
            ),
            (
                BrowserKind::Firefox,
                r"HKCU\Software\ObserverDLTests\case\Mozilla\NativeMessagingHosts\xyz.crvzs.observerdl",
            ),
        ] {
            assert_eq!(
                format!("HKCU\\{}", options.registry_key_path(browser)),
                expected
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn register_and_unregister_round_trip_using_isolated_registry_root() {
        let dir = tempfile::tempdir().unwrap();
        let host_exe = dir.path().join("observerdl-native-host.exe");
        std::fs::write(&host_exe, b"stub").unwrap();
        let manifest_dir = dir.path().join("native-host");
        let root = format!(
            r"Software\ObserverDLTests\reg-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = root.replace(['{', '}'], "");
        let options =
            RegistrationOptions::new(&host_exe, &manifest_dir).with_registry_root(&root);

        // Cleanup guard ensures even a failed assertion removes the isolated test key.
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_registry_key_tree(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        let before = status(&options);
        assert!(!before.any_registered());
        assert!(before
            .entries
            .iter()
            .all(|entry| !entry.registered && !entry.points_to_expected));

        let registered = register_host(&options).unwrap();
        assert!(registered.all_registered(), "{registered:?}");
        assert!(options.manifest_path(ManifestKind::Chromium).is_file());
        assert!(options.manifest_path(ManifestKind::Firefox).is_file());

        let chromium: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(options.manifest_path(ManifestKind::Chromium)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            chromium["allowed_origins"][0],
            format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/")
        );
        let firefox: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(options.manifest_path(ManifestKind::Firefox)).unwrap(),
        )
        .unwrap();
        assert_eq!(firefox["allowed_extensions"][0], branding::FIREFOX_EXTENSION_ID);

        // A stale executable path makes status report not-pointing-to-expected.
        let stale_dir = tempfile::tempdir().unwrap();
        let other_exe = stale_dir.path().join("observerdl-native-host.exe");
        std::fs::write(&other_exe, b"stub").unwrap();
        let stale_options = RegistrationOptions::new(&other_exe, &manifest_dir)
            .with_registry_root(&root);
        let stale = status(&stale_options);
        assert!(stale.any_registered());
        assert!(!stale.all_registered());
        assert!(stale
            .entries
            .iter()
            .all(|entry| entry.registered && !entry.points_to_expected));

        unregister_host(&options).unwrap();
        let after = status(&options);
        assert!(!after.any_registered());
        assert!(!options.manifest_path(ManifestKind::Chromium).exists());
        assert!(!options.manifest_path(ManifestKind::Firefox).exists());
    }

    #[test]
    fn register_rejects_missing_host_executable_without_touching_registry() {
        let dir = tempfile::tempdir().unwrap();
        let options = RegistrationOptions::new(
            dir.path().join("missing.exe"),
            dir.path().join("manifests"),
        )
        .with_registry_root(r"Software\ObserverDLTests\should-not-exist");
        let err = register_host(&options).unwrap_err();
        assert!(err.to_string().contains("not found"));
        assert!(!options.manifest_path(ManifestKind::Chromium).exists());
    }
}
