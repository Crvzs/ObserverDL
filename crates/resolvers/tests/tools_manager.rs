use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use observerdl_resolvers::{
    sha256_hex, InstallOptions, MediaToolManager, ScriptEntry, SignedManifest, ToolEntry,
    ToolError, ToolKind, ToolOrigin,
};
use tempfile::tempdir;

async fn spawn_assets(
    assets: BTreeMap<String, Vec<u8>>,
) -> (String, tokio::task::JoinHandle<()>) {
    let state = Arc::new(assets);
    let app = Router::new()
        .route(
            "/{*path}",
            get(
                |State(assets): State<Arc<BTreeMap<String, Vec<u8>>>>,
                 axum::extract::Path(path): axum::extract::Path<String>| async move {
                    match assets.get(&path) {
                        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

fn yt_manifest(url: &str, sha256: &str) -> SignedManifest {
    SignedManifest {
        bundle_version: "1.0.0".to_string(),
        scripts: vec![ScriptEntry {
            id: "demo".to_string(),
            path: "demo.lua".to_string(),
            version: Some("1.0.0".to_string()),
            sha256: sha256_hex(b"-- demo"),
        }],
        yt_dlp: Some(ToolEntry {
            version: "2026.12.01".to_string(),
            url: url.to_string(),
            sha256: sha256.to_string(),
            license: "Unlicense".to_string(),
        }),
        ffmpeg_lgpl: None,
    }
}

fn loopback_options() -> InstallOptions {
    InstallOptions {
        allow_loopback_http: true,
        max_bytes: 16 * 1024 * 1024,
    }
}

fn make_ffmpeg_zip(inner_exe: &[u8]) -> Vec<u8> {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer
        .start_file(
            "ffmpeg-master-latest-win64-lgpl/bin/ffmpeg.exe",
            options,
        )
        .unwrap();
    writer.write_all(inner_exe).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn test_path_precedence_over_tools_dir_and_tools_dir_fallback() {
    let dir = tempdir().unwrap();
    let path_dir = dir.path().join("path-bin");
    let tools_dir = dir.path().join("tools");
    std::fs::create_dir_all(&path_dir).unwrap();
    std::fs::create_dir_all(&tools_dir).unwrap();

    // Only tools_dir has binaries: manager resolves from tools_dir.
    std::fs::write(tools_dir.join("yt-dlp.exe"), b"tools-yt").unwrap();
    std::fs::write(tools_dir.join("ffmpeg.exe"), b"tools-ff").unwrap();
    let manager = MediaToolManager::with_path_env(&tools_dir, Some(OsString::from("")));
    let yt = manager.resolve_yt_dlp().unwrap();
    assert_eq!(yt.kind, ToolKind::YtDlp);
    assert_eq!(yt.origin, ToolOrigin::ToolsDir);
    assert_eq!(yt.path, tools_dir.join("yt-dlp.exe"));
    let ff = manager.resolve_ffmpeg().unwrap();
    assert_eq!(ff.kind, ToolKind::Ffmpeg);
    assert_eq!(ff.origin, ToolOrigin::ToolsDir);

    // Now PATH also has yt-dlp.exe: PATH wins for yt-dlp, ffmpeg still from tools_dir.
    std::fs::write(path_dir.join("yt-dlp.exe"), b"path-yt").unwrap();
    let manager = MediaToolManager::with_path_env(&tools_dir, Some(path_dir.as_os_str().to_owned()));
    let yt = manager.resolve_yt_dlp().unwrap();
    assert_eq!(yt.origin, ToolOrigin::Path);
    assert_eq!(yt.path, path_dir.join("yt-dlp.exe"));
    let ff = manager.resolve_ffmpeg().unwrap();
    assert_eq!(ff.origin, ToolOrigin::ToolsDir);
    assert_eq!(ff.path, tools_dir.join("ffmpeg.exe"));

    // Missing tools resolve to None.
    let empty = dir.path().join("empty");
    let manager = MediaToolManager::with_path_env(&empty, None);
    assert!(manager.resolve_yt_dlp().is_none());
    assert!(manager.resolve_ffmpeg().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_yt_dlp_install_verifies_checksum_atomically() {
    let payload = b"MZ-fake-yt-dlp-binary-v2".to_vec();
    let mut assets = BTreeMap::new();
    assets.insert("yt-dlp.exe".to_string(), payload.clone());
    let (base, _handle) = spawn_assets(assets).await;
    let manifest = yt_manifest(
        &format!("{base}/yt-dlp.exe"),
        &sha256_hex(&payload),
    );

    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    std::fs::create_dir_all(&tools_dir).unwrap();
    // Pre-existing stale binary must be replaced cleanly.
    std::fs::write(tools_dir.join("yt-dlp.exe"), b"old-binary").unwrap();

    let manager = MediaToolManager::with_path_env(&tools_dir, Some(OsString::from("")));
    let report = manager
        .install_from_manifest(&manifest, ToolKind::YtDlp, loopback_options())
        .await
        .unwrap();
    assert_eq!(report.kind, ToolKind::YtDlp);
    assert_eq!(report.version, "2026.12.01");
    assert_eq!(report.license, "Unlicense");
    assert_eq!(report.downloaded_bytes, payload.len());
    assert_eq!(report.path, tools_dir.join("yt-dlp.exe"));
    assert_eq!(std::fs::read(&report.path).unwrap(), payload);

    let resolved = manager.resolve_yt_dlp().unwrap();
    assert_eq!(resolved.origin, ToolOrigin::ToolsDir);
    assert_eq!(resolved.path, report.path);

    let leftovers: Vec<_> = std::fs::read_dir(&tools_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_checksum_mismatch_leaves_existing_tool_untouched() {
    let payload = b"tampered-payload".to_vec();
    let mut assets = BTreeMap::new();
    assets.insert("yt-dlp.exe".to_string(), payload.clone());
    let (base, _handle) = spawn_assets(assets).await;
    let wrong_hash = "0".repeat(64);
    let manifest = yt_manifest(&format!("{base}/yt-dlp.exe"), &wrong_hash);

    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    std::fs::create_dir_all(&tools_dir).unwrap();
    std::fs::write(tools_dir.join("yt-dlp.exe"), b"old-binary").unwrap();

    let manager = MediaToolManager::with_path_env(&tools_dir, Some(OsString::from("")));
    let err = manager
        .install_from_manifest(&manifest, ToolKind::YtDlp, loopback_options())
        .await
        .unwrap_err();
    match err {
        ToolError::ChecksumMismatch { expected, actual } => {
            assert_eq!(expected, wrong_hash);
            assert_eq!(actual, sha256_hex(&payload));
        }
        other => panic!("expected checksum mismatch, got {other:?}"),
    }
    assert_eq!(
        std::fs::read(tools_dir.join("yt-dlp.exe")).unwrap(),
        b"old-binary"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_plain_http_is_rejected_in_production_options() {
    let payload = b"MZ-fake".to_vec();
    let mut assets = BTreeMap::new();
    assets.insert("yt-dlp.exe".to_string(), payload.clone());
    let (base, _handle) = spawn_assets(assets).await;
    let manifest = yt_manifest(&format!("{base}/yt-dlp.exe"), &sha256_hex(&payload));

    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    let manager = MediaToolManager::with_path_env(&tools_dir, None);
    let err = manager
        .install_from_manifest(&manifest, ToolKind::YtDlp, InstallOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::InvalidUrl(_)), "{err:?}");
    assert!(!tools_dir.join("yt-dlp.exe").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_gpl_ffmpeg_is_rejected_before_download() {
    let payload = b"MZ-should-not-download".to_vec();
    let mut assets = BTreeMap::new();
    assets.insert("ffmpeg.zip".to_string(), payload.clone());
    let (base, _handle) = spawn_assets(assets).await;

    let mut manifest = yt_manifest("https://example.com/yt-dlp.exe", &"a".repeat(64));
    manifest.ffmpeg_lgpl = Some(ToolEntry {
        version: "7.1".to_string(),
        url: format!("{base}/ffmpeg.zip"),
        sha256: sha256_hex(&payload),
        license: "GPL-3.0-or-later".to_string(),
    });

    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    let manager = MediaToolManager::with_path_env(&tools_dir, None);
    let err = manager
        .install_from_manifest(&manifest, ToolKind::Ffmpeg, loopback_options())
        .await
        .unwrap_err();
    match err {
        ToolError::NonLgplFfmpeg(license) => assert_eq!(license, "GPL-3.0-or-later"),
        other => panic!("expected NonLgplFfmpeg, got {other:?}"),
    }
    assert!(!tools_dir.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_lgpl_ffmpeg_zip_extracts_ffmpeg_exe_after_checksum() {
    let inner_exe = b"MZ-real-ffmpeg-payload".to_vec();
    let zip_bytes = make_ffmpeg_zip(&inner_exe);
    let mut assets = BTreeMap::new();
    assets.insert("ffmpeg.zip".to_string(), zip_bytes.clone());
    let (base, _handle) = spawn_assets(assets).await;

    let mut manifest = yt_manifest("https://example.com/yt-dlp.exe", &"a".repeat(64));
    manifest.ffmpeg_lgpl = Some(ToolEntry {
        version: "7.1-lgpl".to_string(),
        url: format!("{base}/ffmpeg.zip"),
        sha256: sha256_hex(&zip_bytes),
        license: "LGPL-3.0-or-later".to_string(),
    });

    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    let manager = MediaToolManager::with_path_env(&tools_dir, None);
    let report = manager
        .install_from_manifest(&manifest, ToolKind::Ffmpeg, loopback_options())
        .await
        .unwrap();
    assert_eq!(report.path, tools_dir.join("ffmpeg.exe"));
    assert_eq!(report.downloaded_bytes, zip_bytes.len());
    assert_eq!(std::fs::read(&report.path).unwrap(), inner_exe);
    let resolved = manager.resolve_ffmpeg().unwrap();
    assert_eq!(resolved.origin, ToolOrigin::ToolsDir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ffmpeg_zip_without_exe_is_rejected() {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("not-ffmpeg.txt", options).unwrap();
    writer.write_all(b"nope").unwrap();
    let zip_bytes = writer.finish().unwrap().into_inner();

    let mut assets = BTreeMap::new();
    assets.insert("ffmpeg.zip".to_string(), zip_bytes.clone());
    let (base, _handle) = spawn_assets(assets).await;
    let mut manifest = yt_manifest("https://example.com/yt-dlp.exe", &"a".repeat(64));
    manifest.ffmpeg_lgpl = Some(ToolEntry {
        version: "7.1-lgpl".to_string(),
        url: format!("{base}/ffmpeg.zip"),
        sha256: sha256_hex(&zip_bytes),
        license: "LGPL-3.0-or-later".to_string(),
    });
    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    let manager = MediaToolManager::with_path_env(&tools_dir, None);
    let err = manager
        .install_from_manifest(&manifest, ToolKind::Ffmpeg, loopback_options())
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::UnsafeArchive(_)), "{err:?}");
    assert!(!tools_dir.join("ffmpeg.exe").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_empty_placeholder_sha256_rejected_before_download() {
    let manifest = yt_manifest(
        "http://127.0.0.1:9/unreachable-yt-dlp.exe",
        observerdl_resolvers::EMPTY_SHA256_HEX,
    );
    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    let manager = MediaToolManager::with_path_env(&tools_dir, None);
    let err = manager
        .install_from_manifest(&manifest, ToolKind::YtDlp, loopback_options())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ToolError::InvalidEntry(ref msg) if msg.contains("placeholder")),
        "expected InvalidEntry placeholder error, got {err:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ffmpeg_zip_symlink_entry_is_skipped() {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default();
    writer
        .add_symlink("ffmpeg-pkg/bin/ffmpeg.exe", "/etc/passwd", options)
        .unwrap();
    let zip_bytes = writer.finish().unwrap().into_inner();

    let mut assets = BTreeMap::new();
    assets.insert("ffmpeg.zip".to_string(), zip_bytes.clone());
    let (base, _handle) = spawn_assets(assets).await;
    let mut manifest = yt_manifest("https://example.com/yt-dlp.exe", &"a".repeat(64));
    manifest.ffmpeg_lgpl = Some(ToolEntry {
        version: "7.1-lgpl".to_string(),
        url: format!("{base}/ffmpeg.zip"),
        sha256: sha256_hex(&zip_bytes),
        license: "LGPL-3.0-or-later".to_string(),
    });
    let dir = tempdir().unwrap();
    let tools_dir = dir.path().join("tools");
    let manager = MediaToolManager::with_path_env(&tools_dir, None);
    let err = manager
        .install_from_manifest(&manifest, ToolKind::Ffmpeg, loopback_options())
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::UnsafeArchive(_)), "{err:?}");
    assert!(!tools_dir.join("ffmpeg.exe").exists());
}
