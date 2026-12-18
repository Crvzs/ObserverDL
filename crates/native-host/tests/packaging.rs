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
#[test]
fn build_release_powershell_script_parses_with_zero_errors() {
    let script = workspace_root().join("scripts/build-release.ps1");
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
        "scripts/build-release.ps1 failed PowerShell parsing:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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
