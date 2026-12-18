//! Sanity checks for release docs, installer script, build script, and Winget manifests.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn legal_and_provenance_docs_exist_with_required_coverage() {
    let root = workspace_root();
    for name in ["LICENSE", "NOTICE", "THIRD_PARTY.md", "SOURCE-OFFER.md"] {
        let path = root.join(name);
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{} missing: {err}", path.display()));
        assert!(!raw.trim().is_empty(), "{name} is empty");
    }

    let license = std::fs::read_to_string(root.join("LICENSE")).unwrap();
    assert!(license.contains("MIT License"));
    assert!(license.contains("WITHOUT WARRANTY OF ANY KIND"));

    let notice = std::fs::read_to_string(root.join("NOTICE")).unwrap();
    for needle in [
        "Audio-Music-Converter",
        "Fraunces",
        "Archivo",
        "Departure Mono",
        "yt-dlp",
        "Unlicense",
        "FFmpeg",
        "LGPL",
    ] {
        assert!(notice.contains(needle), "NOTICE missing {needle}");
    }

    let third_party = std::fs::read_to_string(root.join("THIRD_PARTY.md")).unwrap();
    for needle in [
        "| Crate | Version | License |",
        "Fraunces",
        "yt-dlp",
        "FFmpeg (LGPL build)",
    ] {
        assert!(
            third_party.contains(needle),
            "THIRD_PARTY.md missing {needle}"
        );
    }

    let source_offer = std::fs::read_to_string(root.join("SOURCE-OFFER.md")).unwrap();
    for needle in ["LGPL", "corresponding source", "three years", "ffmpeg"] {
        assert!(
            source_offer.contains(needle),
            "SOURCE-OFFER.md missing {needle}"
        );
    }
}

#[test]
fn inno_setup_script_is_per_user_hkcu_and_installs_all_binaries() {
    let raw = std::fs::read_to_string(workspace_root().join("installer/observerdl.iss")).unwrap();
    for needle in [
        "PrivilegesRequired=lowest",
        r"DefaultDirName={localappdata}\ObserverDL",
        r#"AppUserModelID: "ObserverDL.ObserverDL""#,
        r"observerdl-native-host.exe",
        r"observerdl-cli.exe",
        r"bundle-signer.exe",
        r"extension\*",
        r"{userappdata}\observerdl\ObserverDL\config\native-host",
        r"Software\Google\Chrome\NativeMessagingHosts\xyz.crvzs.observerdl",
        r"Software\Microsoft\Edge\NativeMessagingHosts\xyz.crvzs.observerdl",
        r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\xyz.crvzs.observerdl",
        r"Software\Mozilla\NativeMessagingHosts\xyz.crvzs.observerdl",
        "hkmpepnonfpmdgmflficndmognnfpkcp",
        "ChromiumStoreExtensionId",
        "AllowedOrigins",
        "SetupIconFile=..\\crates\\app\\assets\\observerdl.ico",
        "UninstallDisplayIcon={app}\\observerdl.exe",
        "observerdl@crvzs.xyz",
        "CurUninstallStepChanged",
        "RemoveHostManifests",
    ] {
        assert!(raw.contains(needle), "observerdl.iss missing {needle}");
    }
    assert!(
        !raw.contains("HKLM"),
        "installer must never write to HKLM (HKCU only)"
    );
    assert!(
        raw.contains("[UninstallDelete]") && raw.contains("{app}\\extension"),
        "installer must clean up installed extension files"
    );
}

#[test]
fn build_release_script_has_required_flags_and_artifacts() {
    let raw = std::fs::read_to_string(workspace_root().join("scripts/build-release.ps1")).unwrap();
    for needle in [
        "ResolverPubKeyHex",
        "OBSERVERDL_RESOLVER_PUBKEY_HEX",
        "SkipInstaller",
        "observerdl.exe",
        "observerdl-native-host.exe",
        "observerdl-cli.exe",
        "bundle-signer.exe",
        "portable.flag",
        "ObserverDL-$Version-win64-portable.zip",
        "SHA256SUMS.txt",
        "observerdl.iss",
        "Get-PeImportNames",
        "forbidden MSVC runtime",
        "vcruntime|msvcp|msvcr|concrt|vccorlib|vcomp|mfc",
    ] {
        assert!(
            raw.contains(needle),
            "scripts/build-release.ps1 missing {needle}"
        );
    }
}

#[test]
fn cargo_config_statically_links_the_msvc_crt() {
    let raw = std::fs::read_to_string(workspace_root().join(".cargo/config.toml"))
        .expect("read .cargo/config.toml");
    assert!(
        raw.contains("[target.x86_64-pc-windows-msvc]"),
        ".cargo/config.toml must configure x86_64-pc-windows-msvc"
    );
    assert!(
        raw.contains("target-feature=+crt-static"),
        ".cargo/config.toml must enable +crt-static"
    );
}

#[cfg(windows)]
fn assert_powershell_script_parses(relative: &str) {
    let script = workspace_root().join(relative);
    let escaped = script.display().to_string().replace('\'', "''");
    let command = format!(
        "$tokens=$null; $errors=$null; [void][System.Management.Automation.Language.Parser]::ParseFile('{escaped}',[ref]$tokens,[ref]$errors); if ($errors.Count -gt 0) {{ $errors | ForEach-Object {{ Write-Output $_.Message }}; exit 1 }}"
    );
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &command])
        .output()
        .expect("spawn powershell.exe for script parser validation");
    assert!(
        output.status.success(),
        "{relative} failed PowerShell parsing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(windows)]
#[test]
fn build_release_powershell_script_parses_with_zero_errors() {
    assert_powershell_script_parses("scripts/build-release.ps1");
}

#[cfg(windows)]
#[test]
fn package_extension_powershell_script_parses_with_zero_errors() {
    assert_powershell_script_parses("scripts/package-extension.ps1");
}

fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "truncated PNG");
    (
        u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
    )
}

#[test]
fn observerdl_logo_icons_and_windows_resources_are_wired() {
    let root = workspace_root();

    // Canonical vector source + deterministic generator.
    let svg = std::fs::read_to_string(root.join("assets/logo/observerdl.svg"))
        .expect("assets/logo/observerdl.svg must exist");
    for needle in [
        "#111110",
        "#3A3831",
        "#E59A3C",
        "#ECE8DE",
        "observer-rainbow",
        "<circle",
    ] {
        assert!(svg.contains(needle), "observerdl.svg missing {needle}");
    }
    let generator = std::fs::read_to_string(root.join("scripts/generate-icons.mjs"))
        .expect("scripts/generate-icons.mjs must exist");
    for needle in [
        "observerdl.ico",
        "observerdl-256.png",
        "assets/logo/observerdl.svg",
        "icon${size}.png",
        "extension/${target}/icons/${name}",
        "encodeIco",
    ] {
        assert!(
            generator.contains(needle),
            "scripts/generate-icons.mjs missing {needle}"
        );
    }

    // Multi-resolution Windows ICO with PNG-encoded frames at every required size.
    let ico_path = root.join("crates/app/assets/observerdl.ico");
    let ico = std::fs::read(&ico_path)
        .unwrap_or_else(|err| panic!("{} missing: {err}", ico_path.display()));
    assert!(ico.len() > 100);
    assert_eq!(read_u16_le(&ico, 0), 0, "ICO reserved field");
    assert_eq!(read_u16_le(&ico, 2), 1, "ICO type must be icon");
    let count = read_u16_le(&ico, 4) as usize;
    let expected_sizes: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
    assert_eq!(count, expected_sizes.len(), "ICO frame count");
    for (index, expected) in expected_sizes.iter().enumerate() {
        let entry = 6 + index * 16;
        let width = ico[entry] as u32;
        let height = ico[entry + 1] as u32;
        let expected_byte = if *expected == 256 { 0 } else { *expected as u8 };
        assert_eq!(width, expected_byte as u32, "ICO width byte for {expected}");
        assert_eq!(height, expected_byte as u32, "ICO height byte for {expected}");
        assert_eq!(read_u16_le(&ico, entry + 6), 32, "ICO bits per pixel");
        let size = read_u32_le(&ico, entry + 8) as usize;
        let offset = read_u32_le(&ico, entry + 12) as usize;
        assert!(size > 0 && offset + size <= ico.len(), "ICO frame {expected} in bounds");
        let frame = &ico[offset..offset + size];
        assert!(
            frame.starts_with(b"\x89PNG\r\n\x1a\n"),
            "ICO frame {expected} must be PNG-encoded"
        );
        assert_eq!(
            png_size(frame),
            (*expected, *expected),
            "ICO frame {expected} PNG dimensions"
        );
    }

    // Runtime egui icon asset shares the exact 256x256 PNG frame.
    let runtime_png = std::fs::read(root.join("crates/app/assets/observerdl-256.png"))
        .expect("crates/app/assets/observerdl-256.png must exist");
    assert!(runtime_png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(png_size(&runtime_png), (256, 256));

    // Extension PNGs at exact declared pixel dimensions.
    for size in [16_u32, 32, 48, 128] {
        for browser in ["shared", "chromium", "firefox"] {
            let path = root.join(format!("extension/{browser}/icons/icon{size}.png"));
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|err| panic!("{} missing: {err}", path.display()));
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{} is not a PNG",
                path.display()
            );
            assert_eq!(
                png_size(&bytes),
                (size, size),
                "{} must be {size}x{size}",
                path.display()
            );
        }
    }

    // build.rs embeds the icon + clean PE version metadata with winresource.
    let build_rs = std::fs::read_to_string(root.join("crates/app/build.rs"))
        .expect("crates/app/build.rs must exist");
    for needle in [
        "winresource::WindowsResource",
        "assets/observerdl.ico",
        "ProductName",
        "\"ObserverDL\"",
        "FileDescription",
        "ObserverDL Desktop Download Manager",
        "CompanyName",
        "\"Crvzs\"",
        "LegalCopyright",
        "\"MIT License\"",
    ] {
        assert!(build_rs.contains(needle), "build.rs missing {needle}");
    }
    let app_cargo = std::fs::read_to_string(root.join("crates/app/Cargo.toml")).unwrap();
    assert!(app_cargo.contains("[target.'cfg(windows)'.build-dependencies]"));
    assert!(app_cargo.contains("winresource"));
    let theme_rs = std::fs::read_to_string(root.join("crates/app/src/theme.rs")).unwrap();
    assert!(theme_rs.contains("include_bytes!(\"../assets/observerdl-256.png\")"));
    let iss = std::fs::read_to_string(root.join("installer/observerdl.iss")).unwrap();
    assert!(iss.contains("SetupIconFile=..\\crates\\app\\assets\\observerdl.ico"));
    assert!(iss.contains("UninstallDisplayIcon={app}\\observerdl.exe"));
}

#[test]
fn package_extension_script_builds_clean_cws_and_amo_archives() {
    let raw = std::fs::read_to_string(workspace_root().join("scripts/package-extension.ps1"))
        .expect("scripts/package-extension.ps1 must exist");
    for needle in [
        "$ProgressPreference = \"SilentlyContinue\"",
        "observerdl-chromium-cws-",
        "observerdl-firefox-amo-",
        "observerdl-chromium-cws-$Version.zip",
        "observerdl-firefox-amo-$Version.zip",
        "Properties.Remove(\"key\")",
        "manifest.json",
        "background.js",
        "content.js",
        "popup.html",
        "popup.js",
        "popup.css",
        "icons/icon16.png",
        "icons/icon32.png",
        "icons/icon48.png",
        "icons/icon128.png",
        "Cargo.toml",
        "Compress-Archive",
        "browser_specific_settings.gecko.id",
        "Assert-PngDimensions",
    ] {
        assert!(
            raw.contains(needle),
            "scripts/package-extension.ps1 missing {needle}"
        );
    }
}

#[test]
fn extension_runtime_files_match_shared_copies_for_both_browsers() {
    let root = workspace_root().join("extension");
    let runtime_files = [
        "background.js",
        "content.js",
        "popup.html",
        "popup.js",
        "popup.css",
        "icons/icon16.png",
        "icons/icon32.png",
        "icons/icon48.png",
        "icons/icon128.png",
    ];
    for browser in ["chromium", "firefox"] {
        for relative in runtime_files {
            let shared = std::fs::read(root.join("shared").join(relative))
                .unwrap_or_else(|err| panic!("extension/shared/{relative} missing: {err}"));
            let copy = std::fs::read(root.join(browser).join(relative))
                .unwrap_or_else(|err| panic!("extension/{browser}/{relative} missing: {err}"));
            assert_eq!(
                shared, copy,
                "extension/{browser}/{relative} drifted from extension/shared/{relative}"
            );
        }
    }
}

#[test]
fn privacy_policy_and_chrome_web_store_docs_are_publish_ready() {
    let root = workspace_root();
    let privacy = std::fs::read_to_string(root.join("PRIVACY.md"))
        .expect("PRIVACY.md must exist at repository root");
    for needle in [
        "ObserverDL Browser Bridge",
        "Zero personal data collection",
        "analytics",
        "telemetry",
        "native",
        "named pipe",
        "current user",
        "cookies",
        "memory",
        "never written to disk",
        "third parties",
        "https://github.com/Crvzs/ObserverDL",
    ] {
        assert!(
            privacy.to_ascii_lowercase().contains(&needle.to_ascii_lowercase()),
            "PRIVACY.md missing {needle}"
        );
    }

    let store = std::fs::read_to_string(root.join("CHROMEWEBSTORE.md"))
        .expect("CHROMEWEBSTORE.md must exist at repository root");
    for needle in [
        "ObserverDL Browser Bridge",
        "Short summary",
        "Single-Purpose Statement",
        "Full description",
        "Productivity",
        "https://github.com/Crvzs/ObserverDL",
        "https://github.com/Crvzs/ObserverDL/issues",
        "https://github.com/Crvzs/ObserverDL/blob/main/PRIVACY.md",
        "`activeTab`",
        "`downloads`",
        "`cookies`",
        "`contextMenus`",
        "`nativeMessaging`",
        "`storage`",
        "`webRequest`",
        "http://*/*",
        "https://*/*",
        "Data Use",
        "Remote code",
        "observerdl-chromium-cws-",
        "scripts/package-extension.ps1",
        "CHROMIUM_STORE_EXTENSION_ID",
        "ChromiumStoreExtensionId",
        "128",
        "1280",
        "800",
        "docs/screenshots/",
    ] {
        assert!(store.contains(needle), "CHROMEWEBSTORE.md missing {needle}");
    }
    // The store listing must stay in user-benefit language with no code internals.
    for forbidden in [
        "MutationObserver",
        "Shadow DOM",
        "service worker",
        "Service Worker",
        "MV3",
        "Manifest V3",
    ] {
        assert!(
            !store.contains(forbidden),
            "CHROMEWEBSTORE.md must not mention internal term `{forbidden}`"
        );
    }
    let summary_line = store
        .lines()
        .find(|line| line.contains("Short summary"))
        .expect("short summary row");
    let summary = summary_line
        .split('|')
        .nth(2)
        .expect("short summary cell")
        .trim()
        .trim_matches('`');
    assert!(
        summary.chars().count() <= 132,
        "short summary must be <= 132 characters (got {})",
        summary.chars().count()
    );
    assert!(!summary.is_empty());
}

#[test]
fn winget_manifests_are_valid_yaml_for_crvzs_observerdl() {
    let dir = workspace_root().join("winget/Crvzs.ObserverDL/0.1.0");
    let version_path = dir.join("Crvzs.ObserverDL.yaml");
    let installer_path = dir.join("Crvzs.ObserverDL.installer.yaml");
    let locale_path = dir.join("Crvzs.ObserverDL.locale.en-US.yaml");
    for path in [&version_path, &installer_path, &locale_path] {
        let raw = std::fs::read_to_string(path).unwrap();
        let doc: serde_yaml::Value = serde_yaml::from_str(&raw)
            .unwrap_or_else(|err| panic!("{} is not valid YAML: {err}", path.display()));
        assert_eq!(doc["PackageIdentifier"], "Crvzs.ObserverDL");
        assert_eq!(doc["PackageVersion"], "0.1.0");
        let version_text = doc["ManifestVersion"]
            .as_str()
            .unwrap_or_else(|| panic!("{} ManifestVersion must be a string", path.display()));
        let minor = version_text
            .split('.')
            .nth(1)
            .and_then(|part| part.parse::<u32>().ok())
            .unwrap_or(0);
        assert!(
            minor >= 6,
            "{} must target Winget manifest 1.6+ (got {version_text})",
            path.display()
        );
    }

    let installer_raw = std::fs::read_to_string(&installer_path).unwrap();
    let installer: serde_yaml::Value = serde_yaml::from_str(&installer_raw).unwrap();
    assert_eq!(installer["InstallerType"], "inno");
    assert_eq!(installer["Scope"], "user");
    let sha = installer["Installers"][0]["InstallerSha256"]
        .as_str()
        .expect("InstallerSha256 string");
    assert_eq!(sha.len(), 64);
    assert!(sha.chars().all(|ch| ch.is_ascii_hexdigit()));
}
