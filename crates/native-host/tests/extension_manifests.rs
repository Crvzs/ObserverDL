//! Packaging sanity checks for the unpacked MV3 browser extension manifests.

use std::path::{Path, PathBuf};

use observerdl_core::branding;
use observerdl_native_host::protocol::chromium_extension_id_from_key;
use observerdl_native_host::registration::{
    chromium_host_manifest_json, firefox_host_manifest_json, CHROMIUM_EXTENSION_ID,
};
use serde_json::Value;

fn extension_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extension")
}

fn read_json(path: &Path) -> Value {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

fn assert_manifest_assets_exist(root: &Path, manifest: &Value) {
    let background = manifest["background"]["service_worker"]
        .as_str()
        .or_else(|| manifest["background"]["scripts"][0].as_str())
        .expect("manifest background script");
    assert!(
        root.join(background).is_file(),
        "{} background script {} missing",
        root.display(),
        background
    );

    let popup = manifest["action"]["default_popup"]
        .as_str()
        .expect("action.default_popup");
    assert!(
        root.join(popup).is_file(),
        "{} popup {} missing",
        root.display(),
        popup
    );
    for sibling in ["popup.js", "popup.css"] {
        assert!(root.join(sibling).is_file(), "{} missing {sibling}", root.display());
    }

    for map_key in ["default_icon", "icons"] {
        let icons = manifest["action"][map_key]
            .as_object()
            .or_else(|| manifest[map_key].as_object())
            .unwrap_or_else(|| panic!("{map_key} must be an object"));
        assert!(!icons.is_empty(), "{map_key} must list icon files");
        for (size, rel) in icons {
            let rel = rel.as_str().expect("icon path string");
            let path = root.join(rel);
            assert!(path.is_file(), "{} icon {size} missing at {}", root.display(), rel);
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "icon {} is not a PNG",
                path.display()
            );
        }
    }
}

#[test]
fn chromium_manifest_key_derives_exact_host_allowed_origin() {
    let root = extension_root();
    let manifest = read_json(&root.join("chromium/manifest.json"));
    assert_eq!(manifest["manifest_version"], 3);
    assert_eq!(manifest["background"]["service_worker"], "background.js");
    let key = manifest["key"].as_str().expect("chromium manifest key");
    assert!(key.len() > 200, "key must be a real SPKI public key");

    let derived = chromium_extension_id_from_key(key).expect("derive extension id");
    assert_eq!(derived.len(), 32);
    assert!(derived
        .chars()
        .all(|ch| ('a'..='p').contains(&ch)));
    assert_eq!(derived, CHROMIUM_EXTENSION_ID);

    let host_manifest = chromium_host_manifest_json(
        Path::new(r"C:\Apps\ObserverDL\observerdl-native-host.exe"),
        &derived,
    );
    let host: Value = serde_json::from_str(&host_manifest).unwrap();
    let origin = format!("chrome-extension://{derived}/");
    assert_eq!(host["allowed_origins"][0], origin);
    assert_eq!(host["name"], branding::NATIVE_HOST_NAME);
    assert_eq!(host["path"], r"C:\Apps\ObserverDL\observerdl-native-host.exe");

    let permissions = manifest["permissions"]
        .as_array()
        .expect("permissions array");
    for required in [
        "activeTab",
        "downloads",
        "cookies",
        "contextMenus",
        "nativeMessaging",
        "storage",
        "webRequest",
    ] {
        assert!(
            permissions.iter().any(|value| value == required),
            "chromium manifest missing permission {required}"
        );
    }
    assert_eq!(
        manifest["host_permissions"],
        serde_json::json!(["http://*/*", "https://*/*"])
    );
    assert_manifest_assets_exist(&root.join("chromium"), &manifest);
}

#[test]
fn firefox_gecko_id_matches_host_allowed_extensions_and_assets_exist() {
    let root = extension_root();
    let manifest = read_json(&root.join("firefox/manifest.json"));
    assert_eq!(manifest["manifest_version"], 3);
    let gecko_id = manifest["browser_specific_settings"]["gecko"]["id"]
        .as_str()
        .expect("gecko.id");
    assert_eq!(gecko_id, branding::FIREFOX_EXTENSION_ID);
    assert_eq!(gecko_id, "observerdl@crvzs.xyz");

    let host_manifest = firefox_host_manifest_json(
        Path::new(r"C:\Apps\ObserverDL\observerdl-native-host.exe"),
        gecko_id,
    );
    let host: Value = serde_json::from_str(&host_manifest).unwrap();
    assert_eq!(host["allowed_extensions"][0], gecko_id);
    assert_eq!(host["name"], branding::NATIVE_HOST_NAME);

    let permissions = manifest["permissions"]
        .as_array()
        .expect("permissions array");
    for required in [
        "activeTab",
        "downloads",
        "cookies",
        "contextMenus",
        "nativeMessaging",
        "storage",
        "webRequest",
    ] {
        assert!(
            permissions.iter().any(|value| value == required),
            "firefox manifest missing permission {required}"
        );
    }
    assert_eq!(
        manifest["host_permissions"],
        serde_json::json!(["http://*/*", "https://*/*"])
    );
    assert_manifest_assets_exist(&root.join("firefox"), &manifest);
}

#[test]
fn chromium_and_firefox_shared_scripts_match_canonical_shared_sources() {
    let root = extension_root();
    let shared = root.join("shared");
    for browser in ["chromium", "firefox"] {
        for file in [
            "background.js",
            "popup.html",
            "popup.js",
            "popup.css",
            "icons/icon16.png",
            "icons/icon32.png",
            "icons/icon48.png",
            "icons/icon128.png",
        ] {
            let canonical = std::fs::read(shared.join(file)).unwrap();
            let copy = std::fs::read(root.join(browser).join(file)).unwrap();
            assert_eq!(
                canonical, copy,
                "{browser}/{file} drifted from shared/{file}"
            );
        }
    }
    assert!(root.join("README.md").is_file());
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap();
    assert!(readme.contains(CHROMIUM_EXTENSION_ID));
    assert!(readme.contains(branding::FIREFOX_EXTENSION_ID));
}
