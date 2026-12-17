//! Offline coordinator integration tests for the Observer OS desktop app.
//!
//! These tests use only temporary data directories and loopback `127.0.0.1`
//! fixtures. Starting the coordinator never performs outbound network I/O.

use std::io::Write;
use std::time::Duration;

use observerdl_app::coordinator::{CoordinatorConfig, CoordinatorHandle, UiCommand};
use observerdl_app::snapshot::UiSnapshot;
use observerdl_core::model::{BackendKind, DownloadState};
use observerdl_core::paths::AppPaths;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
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
    let archive_path = out_dir.join("vault.zip");
    assert!(
        archive_path.is_file(),
        "encrypted archive must be preserved"
    );
    let extracted_file = out_dir.join("vault").join("secret.txt");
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
