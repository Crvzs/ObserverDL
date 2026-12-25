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

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "truncated PNG header");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width, height)
}

fn assert_overlay_manifest(root: &Path, manifest: &Value) {
    let content_scripts = manifest["content_scripts"]
        .as_array()
        .expect("content_scripts must be an array");
    assert!(!content_scripts.is_empty(), "content_scripts must not be empty");
    let mut injects_content_js = false;
    for entry in content_scripts {
        let matches = entry["matches"]
            .as_array()
            .expect("content_scripts matches array");
        for required in ["http://*/*", "https://*/*"] {
            assert!(
                matches.iter().any(|value| value == required),
                "content_scripts matches missing {required}"
            );
        }
        assert_eq!(entry["run_at"], "document_idle");
        assert_eq!(entry["all_frames"], true);
        let js = entry["js"].as_array().expect("content_scripts js array");
        for script in js {
            let rel = script.as_str().expect("content script path string");
            assert!(
                root.join(rel).is_file(),
                "{} content script {rel} missing",
                root.display()
            );
            if rel == "content.js" {
                injects_content_js = true;
            }
        }
    }
    assert!(injects_content_js, "content_scripts must inject content.js");

    let resources = manifest["web_accessible_resources"]
        .as_array()
        .expect("web_accessible_resources must be an array");
    let mut exposes_icon32 = false;
    for entry in resources {
        let files = entry["resources"]
            .as_array()
            .expect("web_accessible_resources resources array");
        if files.iter().any(|value| value == "icons/icon32.png") {
            let matches = entry["matches"]
                .as_array()
                .expect("web_accessible_resources matches array");
            for required in ["http://*/*", "https://*/*"] {
                assert!(
                    matches.iter().any(|value| value == required),
                    "web_accessible_resources matches missing {required}"
                );
            }
            assert!(
                root.join("icons/icon32.png").is_file(),
                "web-accessible icons/icon32.png missing"
            );
            exposes_icon32 = true;
        }
    }
    assert!(
        exposes_icon32,
        "web_accessible_resources must expose icons/icon32.png for the hover overlay"
    );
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

    for (map_key, icons) in [
        ("default_icon", manifest["action"]["default_icon"].as_object()),
        ("icons", manifest["icons"].as_object()),
    ] {
        let icons = icons.unwrap_or_else(|| panic!("{map_key} must be an object"));
        assert!(!icons.is_empty(), "{map_key} must list icon files");
        for (size, rel) in icons {
            let expected: u32 = size.parse().expect("icon size key must be numeric");
            let rel = rel.as_str().expect("icon path string");
            let path = root.join(rel);
            assert!(path.is_file(), "{} icon {size} missing at {}", root.display(), rel);
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "icon {} is not a PNG",
                path.display()
            );
            let (width, height) = png_dimensions(&bytes);
            assert_eq!(
                (width, height),
                (expected, expected),
                "icon {} must be exactly {expected}x{expected}",
                path.display()
            );
        }
    }

    assert_overlay_manifest(root, manifest);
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
            "content.js",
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

    let popup_html = std::fs::read_to_string(shared.join("popup.html")).unwrap();
    assert!(popup_html.contains("id=\"overlay-toggle\""));
    assert!(!popup_html.contains("<script>") && !popup_html.contains("onclick="));
    let popup_js = std::fs::read_to_string(shared.join("popup.js")).unwrap();
    assert!(popup_js.contains("videoOverlayEnabled"));
    let background = std::fs::read_to_string(shared.join("background.js")).unwrap();
    for needle in [
        "get_tab_media",
        "download_media_item",
        "onResponseStarted",
        "videoOverlayEnabled",
        "bypass_required",
        "grab_links",
    ] {
        assert!(background.contains(needle), "background.js missing {needle}");
    }
    assert!(!background.contains(".then("), "background.js must use async/await");
    let content = std::fs::read_to_string(shared.join("content.js")).unwrap();
    for needle in [
        "attachShadow({ mode: \"closed\" })",
        "getURL(\"icons/icon32.png\")",
        "get_tab_media",
        "download_media_item",
        "Send page to Grabber (yt-dlp)",
        "requestAnimationFrame",
    ] {
        assert!(content.contains(needle), "content.js missing {needle}");
    }
    assert!(!content.contains(".then("), "content.js must use async/await");
    assert!(root.join("README.md").is_file());
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap();
    assert!(readme.contains(CHROMIUM_EXTENSION_ID));
    assert!(readme.contains(branding::FIREFOX_EXTENSION_ID));
}

#[test]
fn background_script_ignores_historical_or_non_active_downloads() {
    let root = extension_root();
    let background = std::fs::read_to_string(root.join("shared/background.js")).unwrap();
    for needle in [
        "MAX_CATCH_AGE_MS",
        "function isFreshActiveDownload(",
        "if (item.state !== \"in_progress\") return false;",
        "item.endTime",
        "item.paused === true",
        "typeof item.startTime !== \"string\"",
        "Date.parse(item.startTime)",
        "if (!Number.isFinite(startMs)) return false;",
        "if (!isFreshActiveDownload(item)) return;",
    ] {
        assert!(
            background.contains(needle),
            "shared/background.js missing historical download guard: {needle}"
        );
    }
    let handle_idx = background
        .find("async function handleCreated(")
        .expect("handleCreated missing");
    let guard_idx = background
        .find("if (!isFreshActiveDownload(item)) return;")
        .expect("isFreshActiveDownload call missing");
    assert!(
        guard_idx > handle_idx,
        "isFreshActiveDownload(item) must be called inside handleCreated"
    );
}

#[test]
fn background_script_pauses_before_catch_and_cleans_up_duplicates() {
    let root = extension_root();
    let background = std::fs::read_to_string(root.join("shared/background.js")).unwrap();
    for needle in [
        "const pendingCatchHolds = new Map();",
        "function beginCatchHold(",
        "function releaseCatchHold(",
        "api.downloads.onDeterminingFilename",
        "async function resumeBrowserDownload(",
        "callApi(api.downloads, \"resume\", itemId)",
        "async function cancelAndCleanupBrowserDownload(",
        "callApi(api.downloads, \"cancel\", itemId)",
        "callApi(api.downloads, \"removeFile\", itemId)",
        "callApi(api.downloads, \"erase\", { id: itemId })",
        "callApi(api.downloads, \"pause\", item.id)",
    ] {
        assert!(
            background.contains(needle),
            "shared/background.js missing duplicate-download guard: {needle}"
        );
    }

    let handle_idx = background
        .find("async function handleCreated(")
        .expect("handleCreated missing");
    let handle_body = &background[handle_idx..];
    let hold_idx = handle_body
        .find("beginCatchHold(item.id);")
        .expect("beginCatchHold call missing in handleCreated");
    let pause_idx = handle_body
        .find("callApi(api.downloads, \"pause\", item.id)")
        .expect("pause call missing in handleCreated");
    let send_idx = handle_body
        .find("sendNative(request)")
        .expect("sendNative(request) missing in handleCreated");
    assert!(
        hold_idx < pause_idx && pause_idx < send_idx,
        "browser download must register hold and pause BEFORE sendNative(request)"
    );
}
