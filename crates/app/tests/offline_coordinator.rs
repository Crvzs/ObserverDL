//! Offline coordinator integration tests for the Observer OS desktop app.
//!
//! These tests use only temporary data directories and loopback `127.0.0.1`
//! fixtures. Starting the coordinator never performs outbound network I/O.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use observerdl_app::coordinator::{CoordinatorConfig, CoordinatorHandle, UiCommand};
use observerdl_app::snapshot::UiSnapshot;
use observerdl_core::model::{BackendKind, DownloadState};
use observerdl_core::paths::AppPaths;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use serde_json::json;
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::AesMode;

async fn wait_for<F>(handle: &mut CoordinatorHandle, label: &str, mut predicate: F) -> UiSnapshot
where
    F: FnMut(&UiSnapshot) -> bool,
{
    match tokio::time::timeout(
        Duration::from_secs(20),
        handle.wait_for_snapshot(|snapshot| predicate(snapshot)),
    )
    .await
    {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => panic!("coordinator stopped while waiting for {label}"),
        Err(_) => panic!("timed out waiting for {label}"),
    }
}

fn start(paths: AppPaths) -> CoordinatorHandle {
    // System toasts stay disabled here just like screenshots/headless runs.
    let config = CoordinatorConfig::new(paths).with_system_toasts(false);
    CoordinatorHandle::start(config).expect("start coordinator")
}

/// Starts a loopback Pixeldrain album fixture (three files) for offline resolver tests.
async fn spawn_pixeldrain_album_fixture(
) -> (String, Arc<HashMap<String, Vec<u8>>>, tokio::task::JoinHandle<()>) {
    let payloads = Arc::new(HashMap::from([
        ("file1".to_string(), vec![0x11u8; 48 * 1024]),
        ("file2".to_string(), vec![0x22u8; 64 * 1024]),
        ("file3".to_string(), vec![0x33u8; 32 * 1024]),
    ]));
    let payloads_for_list = Arc::clone(&payloads);
    let payloads_for_file = Arc::clone(&payloads);
    let app = Router::new()
        .route(
            "/api/list/album1234",
            get(move || {
                let payloads = Arc::clone(&payloads_for_list);
                async move {
                    let size = |id: &str| payloads.get(id).map(Vec::len).unwrap_or(0);
                    Json(json!({
                        "id": "album1234",
                        "title": "Pick One",
                        "files": [
                            { "id": "file1", "name": "one.bin", "size": size("file1") },
                            { "id": "file2", "name": "two.bin", "size": size("file2") },
                            { "id": "file3", "name": "three.bin", "size": size("file3") }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/api/file/{id}",
            get(
                move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let payloads = Arc::clone(&payloads_for_file);
                    async move {
                        match payloads.get(&id) {
                            Some(bytes) => (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, "application/octet-stream")],
                                bytes.clone(),
                            )
                                .into_response(),
                            None => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), payloads, task)
}

fn start_with_pixeldrain_rewrite(paths: AppPaths, base: &str) -> CoordinatorHandle {
    let mut config = CoordinatorConfig::new(paths).with_system_toasts(false);
    config.allow_loopback_http = true;
    config
        .resolver_host_rewrites
        .insert("https://pixeldrain.com".to_string(), base.to_string());
    CoordinatorHandle::start(config).expect("start coordinator with loopback resolver")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_is_offline_and_stages_direct_links_locally() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path());
    let mut handle = start(paths.clone());

    let initial = handle
        .take_initial_snapshot()
        .expect("startup snapshot is available");
    assert!(initial.packages.is_empty());
    assert!(initial.toasts.is_empty());
    assert!(
        !initial.settings.auto_check_updates,
        "update checks must be opt-in"
    );
    assert!(
        !initial.settings.clipboard_watch,
        "clipboard watching must be opt-in"
    );
    assert!(!initial.settings.proxy_pool_apply_to_http);
    assert!(initial.settings.auto_extract_archives);

    assert_eq!(initial.paths.config_dir, dir.path());
    assert_eq!(initial.paths.data_dir, dir.path());
    assert_eq!(initial.paths.resolvers_dir, dir.path().join("resolvers"));
    assert_eq!(initial.paths.tools_dir, dir.path().join("tools"));

    // The embedded Lua resolver baseline is loaded entirely from the binary.
    assert!(!initial.registry.bundle_version.is_empty());
    assert!(!initial.registry.entries.is_empty());
    assert!(initial
        .registry
        .entries
        .iter()
        .any(|entry| entry.id == "mediafire"));
    assert!(initial
        .registry
        .entries
        .iter()
        .all(|entry| entry.source == "embedded"));
    assert!(initial
        .log
        .iter()
        .any(|entry| entry.message.contains("Loaded offline resolver baseline")));

    // Pasting mixed text stages only valid, deduplicated HTTP(S) links and
    // touches no network: direct links are classified purely locally.
    let pasted = "\
        Plain words before https://example.invalid/files/Archive.zip?token=1, \
        and ftp://ignored.invalid/skip.bin plus \
        https://example.invalid/files/Archive.zip?token=1 duplicate";
    assert!(handle.send(UiCommand::AddLinks(pasted.to_string())));
    let staged = wait_for(&mut handle, "direct package staged", |snapshot| {
        snapshot.packages.len() == 1
    })
    .await;
    let package = &staged.packages[0];
    assert_eq!(package.name, "Archive.zip");
    assert_eq!(package.source.label(), "DIRECT");
    assert_eq!(package.downloads.len(), 1);
    assert_eq!(package.badge.label(), "ONLINE");
    let download = &package.downloads[0];
    assert_eq!(download.filename, "Archive.zip");
    assert_eq!(download.backend, BackendKind::HttpSegmented);
    assert_eq!(download.state, DownloadState::Grabbed);
    assert_eq!(download.status_text(), "Ready to download");
    assert_eq!(
        download.url,
        "https://example.invalid/files/Archive.zip?token=1"
    );
    assert!(!dir.path().join("Archive.zip").exists());

    // Text without valid links never stages a package; it surfaces a plain toast.
    assert!(handle.send(UiCommand::AddLinks("no links here at all".into())));
    let warned = wait_for(&mut handle, "no-links warning toast", |snapshot| {
        snapshot
            .toasts
            .iter()
            .any(|toast| toast.title == "No links found" && toast.is_error)
    })
    .await;
    assert_eq!(warned.packages.len(), 1);

    // Removing a package removes its rows without touching files on disk.
    let package_id = package.id;
    assert!(handle.send(UiCommand::RemovePackage(package_id)));
    let removed = wait_for(&mut handle, "package removed", |snapshot| {
        snapshot.packages.is_empty()
    })
    .await;
    assert!(removed.completed_count() == 0);

    handle.shutdown();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_credentials_are_dpapi_protected_redacted_and_persisted() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path());
    let mut handle = start(paths.clone());

    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    assert_eq!(initial.proxies.len(), 0);
    assert!(initial.settings.encrypted_proxies.is_empty());

    assert!(handle.send(UiCommand::SetSpeedLimit(Some(2 * 1024 * 1024))));
    let limited = wait_for(&mut handle, "speed limit applied", |snapshot| {
        snapshot.settings.global_speed_limit_bps == Some(2 * 1024 * 1024)
    })
    .await;
    assert_eq!(limited.aggregate_speed_bps, 0);

    assert!(handle.send(UiCommand::AddProxy(
        "http://alex:hunter2@127.0.0.1:8080".into()
    )));
    let with_proxy = wait_for(&mut handle, "proxy added", |snapshot| {
        !snapshot.proxies.is_empty()
    })
    .await;
    assert_eq!(with_proxy.proxies.len(), 1);
    let shown = &with_proxy.proxies[0];
    assert!(shown.contains("127.0.0.1:8080"), "redacted proxy: {shown}");
    assert!(shown.contains("<redacted>"), "redacted proxy: {shown}");
    assert!(!shown.contains("hunter2"));
    assert_eq!(with_proxy.settings.encrypted_proxies.len(), 1);
    assert!(!with_proxy.settings.encrypted_proxies[0].contains("hunter2"));

    let settings_raw = std::fs::read_to_string(paths.settings_path()).unwrap();
    assert!(!settings_raw.contains("hunter2"));
    let saved: observerdl_core::settings::Settings = serde_json::from_str(&settings_raw).unwrap();
    assert_eq!(saved.encrypted_proxies.len(), 1);
    assert_eq!(saved.global_speed_limit_bps, Some(2 * 1024 * 1024));

    // General settings updates cannot clear or overwrite stored proxy ciphertext.
    let mut next = with_proxy.settings.clone();
    next.encrypted_proxies.clear();
    next.max_connections_per_file = 4;
    next.clipboard_watch = true;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    let updated = wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.max_connections_per_file == 4 && snapshot.settings.clipboard_watch
    })
    .await;
    assert_eq!(updated.settings.encrypted_proxies.len(), 1);
    assert_eq!(updated.proxies.len(), 1);
    assert!(!updated.proxies[0].contains("hunter2"));
    handle.shutdown();

    // A fresh coordinator start reloads the encrypted entries, decrypts them for
    // the pool, and still only exposes redacted URLs in the snapshot.
    let mut restarted = start(paths.clone());
    let reloaded = restarted
        .take_initial_snapshot()
        .expect("reloaded snapshot");
    assert_eq!(reloaded.settings.max_connections_per_file, 4);
    assert!(reloaded.settings.clipboard_watch);
    assert_eq!(reloaded.settings.encrypted_proxies.len(), 1);
    assert_eq!(reloaded.proxies.len(), 1);
    assert!(reloaded.proxies[0].contains("<redacted>"));
    assert!(!reloaded.proxies[0].contains("hunter2"));

    assert!(restarted.send(UiCommand::RemoveProxy(0)));
    let cleared = wait_for(&mut restarted, "proxy removed", |snapshot| {
        snapshot.proxies.is_empty() && snapshot.settings.encrypted_proxies.is_empty()
    })
    .await;
    assert!(cleared.proxies.is_empty());

    // Invalid proxy URLs are rejected without writing anything.
    assert!(restarted.send(UiCommand::AddProxy("not a proxy url".into())));
    let rejected = wait_for(&mut restarted, "invalid proxy toast", |snapshot| {
        snapshot
            .toasts
            .iter()
            .any(|toast| toast.title == "Invalid proxy URL" && toast.is_error)
    })
    .await;
    assert!(rejected.proxies.is_empty());

    assert!(restarted.send(UiCommand::AddProxy(
        "socks5://alice:s3cr3t@203.0.113.7:1080".into()
    )));
    let added = wait_for(&mut restarted, "second proxy added", |snapshot| {
        snapshot.proxies.len() == 1
    })
    .await;
    assert!(!added.proxies[0].contains("s3cr3t"));
    assert!(added.proxies[0].contains("203.0.113.7:1080"));

    assert!(restarted.send(UiCommand::ClearProxies));
    let cleared_all = wait_for(&mut restarted, "all proxies cleared", |snapshot| {
        snapshot.proxies.is_empty() && snapshot.settings.encrypted_proxies.is_empty()
    })
    .await;
    assert!(cleared_all.proxies.is_empty());
    restarted.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_encrypted_archive_requires_password_and_keeps_it_in_memory() {
    // Build an AES-encrypted ZIP served from the loopback mock HTTP server.
    let zip_bytes = {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, "secret123");
            writer.start_file("secret.txt", options).unwrap();
            writer.write_all(b"classified payload").unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    };
    let server = MockHttpServer::start(MockServerConfig {
        body: zip_bytes,
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths.clone());

    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.max_connections_per_file = 2;
    next.auto_extract_archives = true;
    next.delete_archives_after_extract = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "download directory saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(server.url("/vault.zip"))));
    let staged = wait_for(&mut handle, "zip staged", |snapshot| {
        snapshot.packages.len() == 1
    })
    .await;
    assert_eq!(staged.packages[0].name, "vault.zip");
    let package_id = staged.packages[0].id;

    assert!(handle.send(UiCommand::StartAllGrabbed));
    let locked = wait_for(&mut handle, "password needed", |snapshot| {
        snapshot
            .packages
            .first()
            .is_some_and(|package| package.password_needed())
    })
    .await;
    let locked_package = &locked.packages[0];
    assert_eq!(
        locked_package.downloads[0].state,
        DownloadState::PasswordNeeded
    );
    assert!(
        locked_package
            .extraction_note
            .as_deref()
            .is_some_and(|note| note.contains("Password needed")),
        "unexpected extraction note: {:?}",
        locked_package.extraction_note
    );
    let category_dir = out_dir.join("Compressed");
    let archive_path = category_dir.join("vault.zip");
    assert!(
        archive_path.is_file(),
        "encrypted archive must be preserved"
    );
    let extracted_file = category_dir.join("vault").join("secret.txt");
    assert!(!extracted_file.exists());

    // A wrong password marks PasswordNeeded again and is never logged verbatim.
    assert!(handle.send(UiCommand::SubmitArchivePassword {
        package_id,
        password: "wrong-password".into(),
    }));
    let wrong = wait_for(&mut handle, "wrong password feedback", |snapshot| {
        snapshot
            .toasts
            .iter()
            .any(|toast| toast.title == "Incorrect archive password")
    })
    .await;
    assert_eq!(
        wrong.packages[0].downloads[0].state,
        DownloadState::PasswordNeeded
    );
    let wrong_log: String = wrong
        .log
        .iter()
        .map(|entry| entry.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!wrong_log.contains("wrong-password"));
    assert!(!wrong_log.contains("secret123"));

    assert!(handle.send(UiCommand::SubmitArchivePassword {
        package_id,
        password: "secret123".into(),
    }));
    let unlocked = wait_for(&mut handle, "archive unlocked", |snapshot| {
        snapshot.packages.first().is_some_and(|package| {
            package.downloads[0].state == DownloadState::Completed
                && package
                    .extraction_note
                    .as_deref()
                    .is_some_and(|note| note.contains("Extracted 1 file(s)"))
        })
    })
    .await;
    assert_eq!(
        std::fs::read(&extracted_file).unwrap(),
        b"classified payload"
    );
    assert!(archive_path.is_file(), "source archive must remain on disk");
    let unlocked_log: String = unlocked
        .log
        .iter()
        .map(|entry| entry.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!unlocked_log.contains("secret123"));
    assert!(!unlocked_log.contains("wrong-password"));
    // The password is never written into snapshot settings or persisted state.
    let settings_raw = std::fs::read_to_string(paths.settings_path()).unwrap();
    assert!(!settings_raw.contains("secret123"));
    assert!(!settings_raw.contains("wrong-password"));

    // ClearCompleted removes finished packages from queue history without deleting files on disk.
    assert!(handle.send(UiCommand::ClearCompleted));
    let cleared = wait_for(&mut handle, "completed history cleared", |snapshot| {
        snapshot.completed_count() == 0 && snapshot.packages.is_empty()
    })
    .await;
    assert!(cleared.packages.is_empty());
    assert!(
        extracted_file.is_file() && archive_path.is_file(),
        "ClearCompleted must never delete downloaded or extracted files on disk"
    );

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_http_download_completes_and_state_pill_labels_are_clean() {
    assert_eq!(
        observerdl_app::snapshot::state_pill_label(DownloadState::PausedQuota),
        "QUOTA PAUSED"
    );
    assert_eq!(
        observerdl_app::snapshot::state_pill_label(DownloadState::PasswordNeeded),
        "PASSWORD NEEDED"
    );

    let payload = vec![0xABu8; 256 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths);

    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(server.url("/sample.bin"))));
    let staged = wait_for(&mut handle, "sample staged", |snapshot| {
        snapshot.grabber_count() == 1
    })
    .await;
    let package_id = staged.packages[0].id;

    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let completed = wait_for(&mut handle, "sample completed", |snapshot| {
        snapshot.completed_count() == 1
    })
    .await;
    assert_eq!(completed.packages[0].downloads[0].state, DownloadState::Completed);
    assert_eq!(std::fs::read(out_dir.join("sample.bin")).unwrap(), payload);

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_staged_download_is_honored_on_disk_and_invalid_names_are_rejected_or_sanitized() {
    let payload = vec![0x3Cu8; 96 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        content_disposition: Some("attachment; filename=\"probe-name.bin\"".into()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths);

    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(server.url("/original.bin"))));
    let staged = wait_for(&mut handle, "original staged", |snapshot| {
        snapshot.packages.len() == 1
    })
    .await;
    let package_id = staged.packages[0].id;
    let download_id = staged.packages[0].downloads[0].id;
    assert_eq!(staged.packages[0].downloads[0].filename, "original.bin");

    // Whitespace-only names are rejected with an error toast and leave the old name untouched.
    assert!(handle.send(UiCommand::RenameDownload {
        download_id,
        new_filename: "   ".into(),
    }));
    let rejected = wait_for(&mut handle, "empty rename rejected", |snapshot| {
        snapshot
            .toasts
            .iter()
            .any(|toast| toast.title == "Invalid filename" && toast.is_error)
    })
    .await;
    assert_eq!(rejected.packages[0].downloads[0].filename, "original.bin");
    assert_eq!(rejected.packages[0].name, "original.bin");

    // Traversal and forbidden characters are sanitized to a safe leaf name.
    assert!(handle.send(UiCommand::RenameDownload {
        download_id,
        new_filename: "../../evil\\payload.bin".into(),
    }));
    let sanitized = wait_for(&mut handle, "traversal name sanitized", |snapshot| {
        snapshot.packages[0].downloads[0].filename != "original.bin"
    })
    .await;
    let sanitized_name = sanitized.packages[0].downloads[0].filename.clone();
    assert!(
        !sanitized_name.contains('/')
            && !sanitized_name.contains('\\')
            && !sanitized_name.contains(".."),
        "unsafe sanitized filename: {sanitized_name}"
    );
    assert_eq!(sanitized.packages[0].name, sanitized_name);

    // A valid rename before starting is honored on disk even when the server's
    // Content-Disposition advertises a different filename.
    assert!(handle.send(UiCommand::RenameDownload {
        download_id,
        new_filename: "Renamed Clip.bin".into(),
    }));
    let renamed = wait_for(&mut handle, "renamed to final name", |snapshot| {
        snapshot.packages[0].downloads[0].filename == "Renamed Clip.bin"
    })
    .await;
    assert_eq!(renamed.packages[0].name, "Renamed Clip.bin");

    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let completed = wait_for(&mut handle, "renamed download completed", |snapshot| {
        snapshot.completed_count() == 1
    })
    .await;
    assert_eq!(
        completed.packages[0].downloads[0].filename,
        "Renamed Clip.bin"
    );
    assert_eq!(
        std::fs::read(out_dir.join("Renamed Clip.bin")).unwrap(),
        payload
    );
    assert!(!out_dir.join("probe-name.bin").exists());
    assert!(!out_dir.join("original.bin").exists());
    assert!(!out_dir.join(&sanitized_name).exists());

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selective_file_picking_downloads_only_selected_and_removes_unselected_rows() {
    let (base, payloads, _server) = spawn_pixeldrain_album_fixture().await;
    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start_with_pixeldrain_rewrite(paths, &base);

    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(
        "https://pixeldrain.com/l/album1234".into()
    )));
    let staged = wait_for(&mut handle, "pixeldrain album staged", |snapshot| {
        snapshot.grabber_count() == 1
            && snapshot
                .packages
                .first()
                .is_some_and(|package| package.downloads.len() == 3)
    })
    .await;
    let package = &staged.packages[0];
    assert_eq!(package.name, "Pick One");
    let package_id = package.id;
    let ids: Vec<_> = package.downloads.iter().map(|download| download.id).collect();
    let file2_id = package
        .downloads
        .iter()
        .find(|download| download.filename == "two.bin")
        .expect("two.bin staged")
        .id;
    assert!(package.downloads.iter().all(|download| download.selected));

    // Deselect all three files; starting must be a no-op with a "No files selected" toast.
    assert!(handle.send(UiCommand::SetDownloadsSelected {
        download_ids: ids.clone(),
        selected: false,
    }));
    wait_for(&mut handle, "all files deselected", |snapshot| {
        snapshot
            .packages
            .iter()
            .filter(|pkg| pkg.id == package_id)
            .flat_map(|pkg| pkg.downloads.iter())
            .all(|download| !download.selected)
    })
    .await;
    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let warned = wait_for(&mut handle, "no files selected toast", |snapshot| {
        snapshot
            .toasts
            .iter()
            .any(|toast| toast.title == "No files selected")
    })
    .await;
    let untouched = warned
        .packages
        .iter()
        .find(|pkg| pkg.id == package_id)
        .expect("package still in grabber");
    assert_eq!(untouched.downloads.len(), 3);
    assert!(untouched
        .downloads
        .iter()
        .all(|download| download.state == DownloadState::Grabbed));

    // Select only two.bin and start: unselected rows are removed and only two.bin downloads.
    assert!(handle.send(UiCommand::SetDownloadSelected {
        download_id: file2_id,
        selected: true,
    }));
    wait_for(&mut handle, "two.bin selected", |snapshot| {
        snapshot
            .packages
            .iter()
            .find(|pkg| pkg.id == package_id)
            .is_some_and(|pkg| {
                pkg.downloads
                    .iter()
                    .find(|download| download.id == file2_id)
                    .is_some_and(|download| download.selected)
            })
    })
    .await;
    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let completed = wait_for(&mut handle, "selected file completed", |snapshot| {
        snapshot.completed_count() == 1
            && snapshot
                .packages
                .iter()
                .find(|pkg| pkg.id == package_id)
                .is_some_and(|pkg| pkg.all_completed())
    })
    .await;
    let done_pkg = completed
        .packages
        .iter()
        .find(|pkg| pkg.id == package_id)
        .unwrap();
    assert_eq!(done_pkg.downloads.len(), 1);
    assert_eq!(done_pkg.downloads[0].id, file2_id);
    assert_eq!(done_pkg.downloads[0].filename, "two.bin");
    assert_eq!(done_pkg.downloads[0].state, DownloadState::Completed);
    assert_eq!(completed.grabber_count(), 0);
    assert_eq!(completed.downloads_count(), 0);
    assert_eq!(
        std::fs::read(out_dir.join("two.bin")).unwrap(),
        payloads["file2"]
    );
    assert!(!out_dir.join("one.bin").exists());
    assert!(!out_dir.join("three.bin").exists());

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_all_grabbed_starts_only_selected_and_skips_packages_with_zero_selected() {
    let (base, payloads, _server) = spawn_pixeldrain_album_fixture().await;
    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start_with_pixeldrain_rewrite(paths, &base);

    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    // Stage two identical 3-file packages.
    assert!(handle.send(UiCommand::AddLinks(
        "https://pixeldrain.com/l/album1234".into()
    )));
    let first = wait_for(&mut handle, "first album staged", |snapshot| {
        snapshot.grabber_count() == 1 && snapshot.packages.len() == 1
    })
    .await;
    let pkg_a = first.packages[0].id;
    let a_three = first.packages[0]
        .downloads
        .iter()
        .find(|download| download.filename == "three.bin")
        .expect("three.bin in first package")
        .id;
    assert!(handle.send(UiCommand::AddLinks(
        "https://pixeldrain.com/l/album1234".into()
    )));
    let second = wait_for(&mut handle, "second album staged", |snapshot| {
        snapshot.packages.len() == 2 && snapshot.grabber_count() == 2
    })
    .await;
    let pkg_b = second
        .packages
        .iter()
        .find(|package| package.id != pkg_a)
        .expect("second package")
        .id;
    let b_one = second
        .packages
        .iter()
        .find(|package| package.id == pkg_b)
        .expect("second package")
        .downloads
        .iter()
        .find(|download| download.filename == "one.bin")
        .expect("one.bin in second package")
        .id;
    let a_ids: Vec<_> = second
        .packages
        .iter()
        .find(|package| package.id == pkg_a)
        .expect("first package")
        .downloads
        .iter()
        .map(|download| download.id)
        .collect();
    let b_ids: Vec<_> = second
        .packages
        .iter()
        .find(|package| package.id == pkg_b)
        .expect("second package")
        .downloads
        .iter()
        .map(|download| download.id)
        .collect();

    // Package A: only three.bin selected. Package B: nothing selected.
    assert!(handle.send(UiCommand::SetDownloadsSelected {
        download_ids: a_ids,
        selected: false,
    }));
    assert!(handle.send(UiCommand::SetDownloadsSelected {
        download_ids: b_ids,
        selected: false,
    }));
    assert!(handle.send(UiCommand::SetDownloadSelected {
        download_id: a_three,
        selected: true,
    }));
    wait_for(&mut handle, "selection applied", |snapshot| {
        snapshot
            .packages
            .iter()
            .find(|package| package.id == pkg_a)
            .is_some_and(|package| {
                package.downloads.len() == 3
                    && package
                        .downloads
                        .iter()
                        .filter(|download| download.selected)
                        .count()
                        == 1
            })
            && snapshot
                .packages
                .iter()
                .find(|package| package.id == pkg_b)
                .is_some_and(|package| package.downloads.iter().all(|download| !download.selected))
    })
    .await;

    assert!(handle.send(UiCommand::StartAllGrabbed));
    let after_start = wait_for(&mut handle, "selected package completed", |snapshot| {
        snapshot.completed_count() == 1
    })
    .await;
    // Package A finished with only the selected file; package B stays untouched in Grabber.
    let done_a = after_start
        .packages
        .iter()
        .find(|package| package.id == pkg_a)
        .expect("package A");
    assert!(done_a.all_completed());
    assert_eq!(done_a.downloads.len(), 1);
    assert_eq!(done_a.downloads[0].id, a_three);
    let waiting_b = after_start
        .packages
        .iter()
        .find(|package| package.id == pkg_b)
        .expect("package B");
    assert!(waiting_b.all_grabbed());
    assert_eq!(waiting_b.downloads.len(), 3);
    assert_eq!(after_start.grabber_count(), 1);
    assert_eq!(
        std::fs::read(out_dir.join("three.bin")).unwrap(),
        payloads["file3"]
    );
    assert!(!out_dir.join("one.bin").exists());
    assert!(!out_dir.join("two.bin").exists());

    // Select one file in package B and Start All Grabbed again.
    assert!(handle.send(UiCommand::SetDownloadSelected {
        download_id: b_one,
        selected: true,
    }));
    wait_for(&mut handle, "package B selection applied", |snapshot| {
        snapshot
            .packages
            .iter()
            .find(|package| package.id == pkg_b)
            .is_some_and(|package| {
                package
                    .downloads
                    .iter()
                    .filter(|download| download.selected)
                    .count()
                    == 1
            })
    })
    .await;
    assert!(handle.send(UiCommand::StartAllGrabbed));
    let after_second = wait_for(&mut handle, "second package completed", |snapshot| {
        snapshot.completed_count() == 2
    })
    .await;
    let done_b = after_second
        .packages
        .iter()
        .find(|package| package.id == pkg_b)
        .expect("package B completed");
    assert!(done_b.all_completed());
    assert_eq!(done_b.downloads.len(), 1);
    assert_eq!(done_b.downloads[0].id, b_one);
    assert_eq!(after_second.grabber_count(), 0);
    assert_eq!(
        std::fs::read(out_dir.join("one.bin")).unwrap(),
        payloads["file1"]
    );
    assert!(!out_dir.join("two.bin").exists());

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn category_auto_sorting_routes_extensions_and_respects_custom_folder_and_rename() {
    let payload = vec![0x5Au8; 128 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths);
    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    assert!(initial.settings.auto_sort_by_category);
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    let configured = wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;
    // Untouched category folders follow the new default download directory.
    assert_eq!(
        configured.settings.category_folders.compressed,
        out_dir.join("Compressed")
    );
    assert_eq!(
        configured.settings.category_folders.photos,
        out_dir.join("Photos")
    );

    // `.zip` routes into Compressed.
    assert!(handle.send(UiCommand::AddLinks(server.url("/archive.zip"))));
    let zip_staged = wait_for(&mut handle, "zip staged", |snapshot| {
        snapshot.packages.len() == 1
    })
    .await;
    let zip_pkg = &zip_staged.packages[0];
    assert_eq!(zip_pkg.category_label.as_deref(), Some("Compressed"));
    assert!(!zip_pkg.custom_dest_dir);
    assert_eq!(zip_pkg.dest_dir, out_dir.join("Compressed"));
    let zip_pkg_id = zip_pkg.id;
    assert!(handle.send(UiCommand::StartPackage(zip_pkg_id)));
    let zip_done = wait_for(&mut handle, "zip completed", |snapshot| {
        snapshot.completed_count() == 1
            && snapshot.packages[0].downloads[0].state == DownloadState::Completed
    })
    .await;
    assert_eq!(zip_done.packages[0].dest_dir, out_dir.join("Compressed"));
    assert_eq!(
        std::fs::read(out_dir.join("Compressed").join("archive.zip")).unwrap(),
        payload
    );
    assert!(!out_dir.join("archive.zip").exists());

    // `.png` routes into Photos.
    assert!(handle.send(UiCommand::AddLinks(server.url("/holiday.png"))));
    let png_staged = wait_for(&mut handle, "png staged", |snapshot| {
        snapshot.packages.len() == 2
    })
    .await;
    let png_pkg = png_staged
        .packages
        .iter()
        .find(|pkg| pkg.name == "holiday.png")
        .expect("png package staged");
    assert_eq!(png_pkg.category_label.as_deref(), Some("Photos"));
    assert_eq!(png_pkg.dest_dir, out_dir.join("Photos"));
    let png_pkg_id = png_pkg.id;
    assert!(handle.send(UiCommand::StartPackage(png_pkg_id)));
    wait_for(&mut handle, "png completed", |snapshot| {
        snapshot.completed_count() == 2
            && snapshot
                .packages
                .iter()
                .find(|pkg| pkg.id == png_pkg_id)
                .is_some_and(|pkg| pkg.all_completed())
    })
    .await;
    assert_eq!(
        std::fs::read(out_dir.join("Photos").join("holiday.png")).unwrap(),
        payload
    );
    assert!(!out_dir.join("holiday.png").exists());

    // A custom folder chosen via UpdatePackage overrides auto-sorting permanently.
    assert!(handle.send(UiCommand::AddLinks(server.url("/custom.zip"))));
    let custom_staged = wait_for(&mut handle, "custom zip staged", |snapshot| {
        snapshot.packages.len() == 3
    })
    .await;
    let custom_pkg = custom_staged
        .packages
        .iter()
        .find(|pkg| pkg.name == "custom.zip")
        .expect("custom zip staged");
    assert_eq!(custom_pkg.category_label.as_deref(), Some("Compressed"));
    let custom_pkg_id = custom_pkg.id;
    let custom_dir = dir.path().join("explicit-choice");
    assert!(handle.send(UiCommand::UpdatePackage {
        package_id: custom_pkg_id,
        dest_dir: custom_dir.clone(),
        auto_extract: false,
    }));
    let overridden = wait_for(&mut handle, "custom folder applied", |snapshot| {
        snapshot.packages.iter().any(|pkg| {
            pkg.id == custom_pkg_id
                && pkg.dest_dir == custom_dir
                && pkg.custom_dest_dir
                && pkg.category_label.is_none()
        })
    })
    .await;
    assert!(overridden
        .packages
        .iter()
        .any(|pkg| pkg.id == custom_pkg_id && pkg.dest_dir == custom_dir));
    assert!(handle.send(UiCommand::StartPackage(custom_pkg_id)));
    wait_for(&mut handle, "custom zip completed", |snapshot| {
        snapshot.completed_count() == 3
            && snapshot
                .packages
                .iter()
                .find(|pkg| pkg.id == custom_pkg_id)
                .is_some_and(|pkg| pkg.all_completed())
    })
    .await;
    assert_eq!(
        std::fs::read(custom_dir.join("custom.zip")).unwrap(),
        payload
    );
    assert!(!out_dir.join("Compressed").join("custom.zip").exists());

    // Renaming before starting re-evaluates the category folder when the extension changes.
    assert!(handle.send(UiCommand::AddLinks(server.url("/notes.bin"))));
    let notes_staged = wait_for(&mut handle, "notes staged", |snapshot| {
        snapshot.packages.len() == 4
    })
    .await;
    let notes_pkg = notes_staged
        .packages
        .iter()
        .find(|pkg| pkg.name == "notes.bin")
        .expect("notes package staged");
    assert_eq!(notes_pkg.category_label, None);
    assert_eq!(notes_pkg.dest_dir, out_dir);
    let notes_pkg_id = notes_pkg.id;
    let notes_dl_id = notes_pkg.downloads[0].id;
    assert!(handle.send(UiCommand::RenameDownload {
        download_id: notes_dl_id,
        new_filename: "notes.zip".into(),
    }));
    let renamed = wait_for(&mut handle, "renamed to zip", |snapshot| {
        snapshot.packages.iter().any(|pkg| {
            pkg.id == notes_pkg_id
                && pkg.downloads[0].filename == "notes.zip"
                && pkg.dest_dir == out_dir.join("Compressed")
        })
    })
    .await;
    let renamed_pkg = renamed
        .packages
        .iter()
        .find(|pkg| pkg.id == notes_pkg_id)
        .expect("renamed package");
    assert_eq!(renamed_pkg.category_label.as_deref(), Some("Compressed"));
    assert_eq!(renamed_pkg.dest_dir, out_dir.join("Compressed"));
    assert_eq!(renamed_pkg.name, "notes.zip");
    assert!(handle.send(UiCommand::StartPackage(notes_pkg_id)));
    wait_for(&mut handle, "renamed zip completed", |snapshot| {
        snapshot.completed_count() == 4
            && snapshot
                .packages
                .iter()
                .find(|pkg| pkg.id == notes_pkg_id)
                .is_some_and(|pkg| pkg.all_completed())
    })
    .await;
    assert_eq!(
        std::fs::read(out_dir.join("Compressed").join("notes.zip")).unwrap(),
        payload
    );

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extensionless_url_probed_as_png_is_auto_sorted_into_photos() {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;

    let payload: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    let body_for_route = payload.clone();
    let app = Router::new().route(
        "/photo-42",
        get(move || {
            let body = body_for_route.clone();
            async move {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "image/png")],
                    body,
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths);
    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(format!("http://{addr}/photo-42"))));
    let staged = wait_for(&mut handle, "extensionless photo staged", |snapshot| {
        snapshot.grabber_count() == 1
    })
    .await;
    let package = &staged.packages[0];
    assert_eq!(package.downloads[0].filename, "photo-42");
    assert_eq!(package.category_label, None);
    assert_eq!(package.dest_dir, out_dir);
    let package_id = package.id;

    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let completed = wait_for(&mut handle, "photo completed and sorted", |snapshot| {
        snapshot.completed_count() == 1
            && snapshot
                .packages
                .iter()
                .find(|pkg| pkg.id == package_id)
                .is_some_and(|pkg| pkg.dest_dir == out_dir.join("Photos"))
    })
    .await;
    let done_pkg = completed
        .packages
        .iter()
        .find(|pkg| pkg.id == package_id)
        .expect("completed package");
    assert_eq!(done_pkg.downloads[0].filename, "photo-42.png");
    assert_eq!(done_pkg.downloads[0].state, DownloadState::Completed);
    assert_eq!(done_pkg.category_label.as_deref(), Some("Photos"));
    assert!(!done_pkg.custom_dest_dir);
    assert_eq!(done_pkg.dest_dir, out_dir.join("Photos"));
    assert_eq!(
        std::fs::read(out_dir.join("Photos").join("photo-42.png")).unwrap(),
        payload
    );
    assert!(!out_dir.join("photo-42.png").exists());

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_preserves_extension_and_completion_toast_targets_completed_view() {
    use observerdl_app::snapshot::View;

    let payload = vec![0x4Du8; 64 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths);
    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(server.url("/clip.mp4"))));
    let staged = wait_for(&mut handle, "clip.mp4 staged", |snapshot| {
        snapshot.grabber_count() == 1
    })
    .await;
    let package_id = staged.packages[0].id;
    let download_id = staged.packages[0].downloads[0].id;
    assert_eq!(staged.packages[0].downloads[0].filename, "clip.mp4");

    // Renaming without typing `.mp4` automatically preserves the original extension.
    assert!(handle.send(UiCommand::RenameDownload {
        download_id,
        new_filename: "Holiday Highlight".into(),
    }));
    let renamed = wait_for(&mut handle, "extension preserved after rename", |snapshot| {
        snapshot.packages[0].downloads[0].filename == "Holiday Highlight.mp4"
    })
    .await;
    assert_eq!(renamed.packages[0].name, "Holiday Highlight.mp4");
    assert_eq!(renamed.packages[0].category_label.as_deref(), Some("Videos"));
    assert_eq!(renamed.packages[0].dest_dir, out_dir.join("Videos"));

    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let completed = wait_for(&mut handle, "renamed video completed with toast", |snapshot| {
        snapshot.completed_count() == 1
            && snapshot
                .toasts
                .iter()
                .any(|toast| toast.title == "Package complete")
    })
    .await;
    let toast = completed
        .toasts
        .iter()
        .find(|toast| toast.title == "Package complete")
        .expect("completion toast present");
    assert_eq!(toast.target_view, Some(View::Completed));
    assert_eq!(
        std::fs::read(out_dir.join("Videos").join("Holiday Highlight.mp4")).unwrap(),
        payload
    );

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn renaming_extensionless_url_before_probe_inherits_probed_extension() {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;

    let payload: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 9, 8, 7, 6];
    let body_for_route = payload.clone();
    let app = Router::new().route(
        "/asset-99",
        get(move || {
            let body = body_for_route.clone();
            async move {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "image/png")],
                    body,
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let mut handle = start(paths);
    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.clone();
    next.auto_extract_archives = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(&mut handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
    })
    .await;

    assert!(handle.send(UiCommand::AddLinks(format!("http://{addr}/asset-99"))));
    let staged = wait_for(&mut handle, "asset-99 staged", |snapshot| {
        snapshot.grabber_count() == 1
    })
    .await;
    let package_id = staged.packages[0].id;
    let download_id = staged.packages[0].downloads[0].id;

    assert!(handle.send(UiCommand::RenameDownload {
        download_id,
        new_filename: "Vacation".into(),
    }));
    wait_for(&mut handle, "renamed to Vacation", |snapshot| {
        snapshot.packages[0].downloads[0].filename == "Vacation"
    })
    .await;

    assert!(handle.send(UiCommand::StartPackage(package_id)));
    let completed = wait_for(&mut handle, "renamed image probed and sorted", |snapshot| {
        snapshot.completed_count() == 1
            && snapshot
                .packages
                .iter()
                .find(|pkg| pkg.id == package_id)
                .is_some_and(|pkg| pkg.dest_dir == out_dir.join("Photos"))
    })
    .await;
    assert_eq!(completed.packages[0].downloads[0].filename, "Vacation.png");
    assert_eq!(
        std::fs::read(out_dir.join("Photos").join("Vacation.png")).unwrap(),
        payload
    );

    handle.shutdown();
}
