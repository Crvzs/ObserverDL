use observerdl_core::{branding, dpapi, paths::AppPaths, sanitize, settings::Settings};
use tempfile::tempdir;

#[test]
fn test_portable_flag_switches_paths_beside_exe() {
    let dir = tempdir().unwrap();
    let normal = AppPaths::resolve_for_exe(dir.path()).unwrap();
    assert!(!normal.is_portable);

    std::fs::write(dir.path().join("portable.flag"), b"").unwrap();
    let portable = AppPaths::resolve_for_exe(dir.path()).unwrap();
    assert!(portable.is_portable);
    assert_eq!(portable.data_dir(), dir.path().join("data"));
    assert_eq!(portable.settings_path(), dir.path().join("data").join("settings.json"));
    assert_eq!(portable.db_path(), dir.path().join("data").join("state.db"));
}

#[test]
fn test_settings_defaults_enforce_privacy_constraints_and_atomic_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let defaults = Settings::default();
    assert!(!defaults.auto_check_updates);
    assert!(!defaults.clipboard_watch);
    assert_eq!(defaults.max_connections_per_file, 8);
    assert_eq!(defaults.min_split_bytes, 1_048_576);
    assert_eq!(branding::APP_NAME, "ObserverDL");

    defaults.save_atomic(&path).unwrap();
    let (loaded, warning) = Settings::load(&path);
    assert!(warning.is_none());
    assert_eq!(loaded, defaults);
}

#[test]
fn test_corrupt_settings_falls_back_to_defaults() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "{ not valid json").unwrap();
    let (loaded, warning) = Settings::load(&path);
    assert!(warning.is_some(), "corrupt settings must return a warning");
    assert_eq!(loaded, Settings::default());
    assert!(path.exists(), "corrupt file must not be silently destroyed");
}

#[test]
fn test_dpapi_roundtrip_hides_plaintext() {
    let secret = "socks5://alice:s3cr3t@proxy.example:1080";
    let blob = dpapi::protect_string(secret).unwrap();
    assert!(!blob.contains("s3cr3t"));
    assert!(!blob.contains("alice"));
    let plain = dpapi::unprotect_string(&blob).unwrap();
    assert_eq!(plain, secret);
}

#[test]
fn test_sanitize_hostile_and_windows_reserved_names() {
    assert_eq!(sanitize::sanitize_filename("CON.txt"), "_CON.txt");
    assert_eq!(sanitize::sanitize_filename("nul"), "_nul");
    assert_eq!(sanitize::sanitize_filename("COM1.log"), "_COM1.log");
    assert_eq!(sanitize::sanitize_filename("report:final?.pdf ."), "report_final_.pdf");
    assert_eq!(sanitize::sanitize_filename("..."), "download");
    assert!(!sanitize::sanitize_filename("../../evil.exe").contains(".."));

    let base = tempdir().unwrap();
    assert!(sanitize::resolve_safe_child_path(base.path(), "../escape.txt").is_err());
    assert!(sanitize::resolve_safe_child_path(base.path(), r"C:\Windows\System32\cmd.exe").is_err());
    let ok = sanitize::resolve_safe_child_path(base.path(), "sub/CON.txt").unwrap();
    assert!(ok.starts_with(base.path()));
    assert_eq!(ok.file_name().unwrap(), "_CON.txt");
}
