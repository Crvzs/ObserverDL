//! End-to-end named-pipe browser bridge tests (100% offline loopback fixtures).

#![cfg(windows)]

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use observerdl_app::coordinator::{CoordinatorConfig, CoordinatorHandle, UiCommand};
use observerdl_app::snapshot::UiSnapshot;
use observerdl_core::model::DownloadState;
use observerdl_core::paths::AppPaths;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_native_host::client::deliver_request;
use observerdl_native_host::pipe;
use observerdl_native_host::protocol::{
    read_frame_async, write_frame_async, BridgeRequest, BridgeResponse, MAX_FRAME_BYTES,
};
use tempfile::tempdir;

static PIPE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_pipe_name() -> String {
    let id = PIPE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(r"\\.\pipe\observerdl-test-bridge-{}-{}-{}", std::process::id(), id, nanos)
}

fn start(paths: AppPaths, pipe_name: &str) -> CoordinatorHandle {
    let config = CoordinatorConfig::new(paths)
        .with_system_toasts(false)
        .with_bridge_pipe_name(pipe_name);
    CoordinatorHandle::start(config).expect("start coordinator with bridge")
}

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

async fn configure_downloads(handle: &mut CoordinatorHandle, out_dir: &Path) {
    let initial = handle.take_initial_snapshot().expect("initial snapshot");
    let mut next = initial.settings.clone();
    next.default_download_dir = out_dir.to_path_buf();
    next.max_connections_per_file = 2;
    next.auto_extract_archives = false;
    next.delete_archives_after_extract = false;
    assert!(handle.send(UiCommand::UpdateSettings(next)));
    wait_for(handle, "settings saved", |snapshot| {
        snapshot.settings.default_download_dir == out_dir
            && !snapshot.settings.auto_extract_archives
    })
    .await;
}

fn snapshot_contains_secret(snapshot: &UiSnapshot, secret: &str) -> bool {
    let mut haystack = String::new();
    for entry in &snapshot.log {
        haystack.push_str(&entry.message);
        haystack.push('\n');
    }
    for toast in &snapshot.toasts {
        haystack.push_str(&toast.title);
        haystack.push('\n');
        haystack.push_str(&toast.body);
        haystack.push('\n');
    }
    for package in &snapshot.packages {
        haystack.push_str(&package.name);
        haystack.push('\n');
        if let Some(note) = &package.extraction_note {
            haystack.push_str(note);
            haystack.push('\n');
        }
        for download in &package.downloads {
            haystack.push_str(&download.filename);
            haystack.push('\n');
            haystack.push_str(&download.url);
            haystack.push('\n');
            if let Some(note) = &download.status_note {
                haystack.push_str(note);
                haystack.push('\n');
            }
        }
    }
    haystack.contains(secret)
}

fn directory_contains_secret(root: &Path, secret: &str) -> Vec<String> {
    let needle = secret.as_bytes();
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                if bytes
                    .windows(needle.len())
                    .any(|window| window == needle)
                {
                    hits.push(path.display().to_string());
                }
            }
        }
    }
    hits
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ping_returns_pong_over_real_named_pipe() {
    let dir = tempdir().unwrap();
    let pipe_name = unique_pipe_name();
    let mut handle = start(AppPaths::from_data_dir(dir.path()), &pipe_name);
    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");

    let response = deliver_request(&pipe_name, BridgeRequest::Ping, host_exe, false).await;
    match response {
        BridgeResponse::Pong { version, app_name } => {
            assert_eq!(app_name, "ObserverDL");
            assert!(!version.is_empty());
        }
        other => panic!("expected Pong, got {other:?}"),
    }

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_with_ephemeral_cookie_completes_without_persisting_cookie() {
    let payload = vec![0x5Au8; 192 * 1024];
    let cookie = "session=bridge-cookie-9f3a";
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        require_cookie: Some(cookie.to_string()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(data_dir.clone());
    let pipe_name = unique_pipe_name();
    let mut handle = start(paths.clone(), &pipe_name);
    configure_downloads(&mut handle, &out_dir).await;

    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let request = BridgeRequest::CatchDownload {
        url: server.url("/secret.bin"),
        filename: Some("secret.bin".into()),
        referer: Some("https://portal.test/".into()),
        user_agent: Some("BridgeTest/1.0".into()),
        cookie: Some(cookie.into()),
    };
    let response = deliver_request(&pipe_name, request, host_exe, false).await;
    assert!(
        matches!(
            &response,
            BridgeResponse::Accepted {
                mode,
                download_id: Some(_),
                ..
            } if mode == "catch"
        ),
        "expected Accepted catch, got {response:?}"
    );

    let completed = wait_for(&mut handle, "caught download completed", |snapshot| {
        snapshot.completed_count() == 1
    })
    .await;
    let downloaded = out_dir.join("secret.bin");
    assert_eq!(std::fs::read(&downloaded).unwrap(), payload);

    // Ephemeral cookie must never be written to SQLite, settings, or snapshot logs/toasts.
    assert!(!snapshot_contains_secret(&completed, cookie));
    assert!(!snapshot_contains_secret(&completed, "bridge-cookie"));
    let settings_raw = std::fs::read_to_string(paths.settings_path()).unwrap();
    assert!(!settings_raw.contains("bridge-cookie"));
    let hits = directory_contains_secret(&data_dir, "bridge-cookie-9f3a");
    assert!(
        hits.is_empty(),
        "cookie leaked into persisted files: {hits:?}"
    );
    let out_hits = directory_contains_secret(&out_dir, "bridge-cookie-9f3a");
    assert!(out_hits.is_empty(), "cookie leaked into output files: {out_hits:?}");

    // Sanity check the database actually contains the download row (just not the cookie).
    let mut db_bytes = std::fs::read(paths.db_path()).unwrap();
    let db_file_name = paths
        .db_path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let wal_path = paths
        .db_path()
        .with_file_name(format!("{db_file_name}-wal"));
    if let Ok(wal) = std::fs::read(&wal_path) {
        db_bytes.extend_from_slice(&wal);
    }
    assert!(String::from_utf8_lossy(&db_bytes).contains("secret.bin"));

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_401_returns_bypass_required_and_wipes_cookie() {
    let cookie = "session=expired-browser-cookie-77";
    let server = MockHttpServer::start(MockServerConfig {
        body: b"protected payload".to_vec(),
        support_ranges: true,
        require_cookie: Some("required=different".to_string()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(data_dir.clone());
    let pipe_name = unique_pipe_name();
    let mut handle = start(paths.clone(), &pipe_name);
    configure_downloads(&mut handle, &out_dir).await;

    let url = server.url("/protected.bin");
    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let request = BridgeRequest::CatchDownload {
        url: url.clone(),
        filename: Some("protected.bin".into()),
        referer: Some("https://portal.test/".into()),
        user_agent: Some("BridgeTest/1.0".into()),
        cookie: Some(cookie.into()),
    };
    let response = deliver_request(&pipe_name, request, host_exe, false).await;
    match response {
        BridgeResponse::BypassRequired {
            url: returned_url,
            token,
            reason,
            ttl_secs,
        } => {
            assert_eq!(returned_url, url);
            assert!(!token.is_empty());
            assert_eq!(token.len(), 32);
            assert!(reason.contains("401"), "unexpected reason: {reason}");
            assert_eq!(ttl_secs, 60);
        }
        other => panic!("expected BypassRequired, got {other:?}"),
    }

    let failed = wait_for(&mut handle, "401 catch marked failed", |snapshot| {
        snapshot.packages.iter().any(|package| {
            package
                .downloads
                .iter()
                .any(|download| download.state == DownloadState::Failed)
        }) && snapshot
            .log
            .iter()
            .any(|entry| entry.message.contains("browser authentication"))
    })
    .await;
    assert!(!snapshot_contains_secret(&failed, cookie));
    assert!(!snapshot_contains_secret(&failed, "expired-browser-cookie"));
    assert!(failed
        .log
        .iter()
        .any(|entry| entry.message.contains("browser authentication")));
    let settings_raw = std::fs::read_to_string(paths.settings_path()).unwrap();
    assert!(!settings_raw.contains("expired-browser-cookie"));
    let hits = directory_contains_secret(&data_dir, "expired-browser-cookie-77");
    assert!(hits.is_empty(), "cookie leaked into persisted files: {hits:?}");

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_html_login_page_returns_bypass_required() {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;

    let app = Router::new().route(
        "/download/archive.zip",
        get(|| async {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                "<html><body><h1>Sign in</h1></body></html>",
            )
                .into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(data_dir.clone());
    let pipe_name = unique_pipe_name();
    let mut handle = start(paths, &pipe_name);
    configure_downloads(&mut handle, &out_dir).await;

    let url = format!("http://{addr}/download/archive.zip");
    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let request = BridgeRequest::CatchDownload {
        url: url.clone(),
        filename: Some("archive.zip".into()),
        referer: None,
        user_agent: None,
        cookie: Some("session=login-page-cookie".into()),
    };
    let response = deliver_request(&pipe_name, request, host_exe, false).await;
    match response {
        BridgeResponse::BypassRequired {
            url: returned_url,
            token,
            reason,
            ttl_secs,
        } => {
            assert_eq!(returned_url, url);
            assert_eq!(token.len(), 32);
            assert!(reason.to_ascii_lowercase().contains("login"), "reason: {reason}");
            assert_eq!(ttl_secs, 60);
        }
        other => panic!("expected BypassRequired for HTML login page, got {other:?}"),
    }

    let hits = directory_contains_secret(&data_dir, "login-page-cookie");
    assert!(hits.is_empty(), "cookie leaked into persisted files: {hits:?}");

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grab_links_stages_in_grabber_and_emits_focus_signal() {
    let dir = tempdir().unwrap();
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.path().join("app-data"));
    let pipe_name = unique_pipe_name();
    let mut handle = start(paths, &pipe_name);
    configure_downloads(&mut handle, &out_dir).await;
    assert!(!handle.take_focus_grabber_request());

    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let response = deliver_request(
        &pipe_name,
        BridgeRequest::GrabLinks {
            urls: vec![
                "https://example.invalid/files/One.zip".into(),
                "https://example.invalid/files/Two.zip".into(),
            ],
            page_url: Some("https://example.invalid/".into()),
        },
        host_exe,
        false,
    )
    .await;
    assert_eq!(
        response,
        BridgeResponse::Accepted {
            mode: "grab".into(),
            download_id: None,
            staged_count: Some(2),
        }
    );
    assert!(handle.take_focus_grabber_request());
    assert!(!handle.take_focus_grabber_request());

    let staged = wait_for(&mut handle, "two links staged in Grabber", |snapshot| {
        snapshot.grabber_count() == 2
    })
    .await;
    assert_eq!(staged.packages.len(), 2);
    assert!(staged
        .packages
        .iter()
        .all(|package| package.all_grabbed()));

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_and_invalid_frames_are_rejected_cleanly_over_pipe() {
    let dir = tempdir().unwrap();
    let pipe_name = unique_pipe_name();
    let mut handle = start(AppPaths::from_data_dir(dir.path()), &pipe_name);

    // Oversized frame: only the length prefix is needed; server must reject before allocation.
    let mut client = pipe::connect_pipe(&pipe_name).expect("connect oversized client");
    let prefix = (MAX_FRAME_BYTES as u32 + 1).to_le_bytes();
    use tokio::io::AsyncWriteExt as _;
    client.write_all(&prefix).await.unwrap();
    client.flush().await.unwrap();
    let mut client = client;
    let payload = read_frame_async(&mut client)
        .await
        .unwrap()
        .expect("rejection frame");
    let response: BridgeResponse = serde_json::from_slice(&payload).unwrap();
    assert!(matches!(response, BridgeResponse::Rejected { .. }));

    // Invalid schema (file:// URL) gets a clean Rejected response.
    let mut client = pipe::connect_pipe(&pipe_name).expect("connect invalid client");
    let invalid = serde_json::json!({
        "type": "catch_download",
        "url": "file:///C:/Windows/win.ini"
    });
    write_frame_async(&mut client, &invalid).await.unwrap();
    let payload = read_frame_async(&mut client)
        .await
        .unwrap()
        .expect("rejection frame");
    let response: BridgeResponse = serde_json::from_slice(&payload).unwrap();
    match response {
        BridgeResponse::Rejected { reason } => {
            assert!(reason.contains("scheme") || reason.contains("http"), "{reason}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_dialog_confirm_renames_and_uses_custom_folder_without_persisting_cookie() {
    use std::sync::{Arc, Mutex};
    use observerdl_app::catch_dialog::CatchDialogRequest;

    let payload = vec![0xA5u8; 64 * 1024];
    let cookie = "session=dialog-confirm-cookie-42";
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        require_cookie: Some(cookie.to_string()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let default_dir = dir.path().join("default-downloads");
    let custom_dir = dir.path().join("custom-folder");
    std::fs::create_dir_all(&default_dir).unwrap();
    std::fs::create_dir_all(&custom_dir).unwrap();

    let captured: Arc<Mutex<Vec<CatchDialogRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_for_launcher = captured.clone();
    let custom_dir_for_launcher = custom_dir.clone();
    let launcher = Arc::new(move |req: CatchDialogRequest, tx: tokio::sync::mpsc::UnboundedSender<UiCommand>| {
        captured_for_launcher.lock().unwrap().push(req.clone());
        // Simulate user renaming without typing the extension; coordinator must preserve `.mp4`.
        let _ = tx.send(UiCommand::ConfirmBrowserCatch {
            download_id: req.download_id,
            filename: "renamed_clip".to_string(),
            dest_dir: custom_dir_for_launcher.clone(),
            custom_dest_dir: true,
            auto_extract: false,
        });
    });

    let paths = AppPaths::from_data_dir(data_dir.clone());
    let pipe_name = unique_pipe_name();
    let config = CoordinatorConfig::new(paths.clone())
        .with_system_toasts(false)
        .with_bridge_pipe_name(&pipe_name)
        .with_catch_dialog_launcher(launcher);
    let mut handle = CoordinatorHandle::start(config).expect("start coordinator with dialog");
    configure_downloads(&mut handle, &default_dir).await;

    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let request = BridgeRequest::CatchDownload {
        url: server.url("/clip.mp4"),
        filename: None,
        referer: Some("https://videos.test/".into()),
        user_agent: Some("BridgeDialogTest/1.0".into()),
        cookie: Some(cookie.into()),
    };
    let response = deliver_request(&pipe_name, request, host_exe, false).await;
    assert!(
        matches!(
            &response,
            BridgeResponse::Accepted {
                mode,
                download_id: Some(_),
                ..
            } if mode == "catch"
        ),
        "expected Accepted catch, got {response:?}"
    );

    let completed = wait_for(&mut handle, "dialog-confirmed download completed", |snapshot| {
        snapshot.completed_count() == 1
    })
    .await;

    let dialogs = captured.lock().unwrap();
    assert_eq!(dialogs.len(), 1);
    assert_eq!(dialogs[0].filename, "clip.mp4");
    assert_eq!(dialogs[0].total_bytes, Some(payload.len() as u64));
    assert_eq!(dialogs[0].category_label.as_deref(), Some("Videos"));

    let saved_path = custom_dir.join("renamed_clip.mp4");
    assert_eq!(std::fs::read(&saved_path).unwrap(), payload);
    assert!(!default_dir.join("clip.mp4").exists());

    assert!(!snapshot_contains_secret(&completed, cookie));
    let hits = directory_contains_secret(&data_dir, "dialog-confirm-cookie-42");
    assert!(hits.is_empty(), "cookie leaked into persisted files: {hits:?}");

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_dialog_cancel_removes_staged_item_and_wipes_cookie() {
    use std::sync::{Arc, Mutex};
    use observerdl_app::catch_dialog::CatchDialogRequest;

    let cookie = "session=dialog-cancel-cookie-99";
    let server = MockHttpServer::start(MockServerConfig {
        body: b"do not download me".to_vec(),
        support_ranges: true,
        require_cookie: Some(cookie.to_string()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();

    let cancelled_once = Arc::new(Mutex::new(false));
    let flag = cancelled_once.clone();
    let launcher = Arc::new(move |req: CatchDialogRequest, tx: tokio::sync::mpsc::UnboundedSender<UiCommand>| {
        *flag.lock().unwrap() = true;
        let _ = tx.send(UiCommand::CancelBrowserCatch(req.download_id));
    });

    let paths = AppPaths::from_data_dir(data_dir.clone());
    let pipe_name = unique_pipe_name();
    let config = CoordinatorConfig::new(paths.clone())
        .with_system_toasts(false)
        .with_bridge_pipe_name(&pipe_name)
        .with_catch_dialog_launcher(launcher);
    let mut handle = CoordinatorHandle::start(config).expect("start coordinator with dialog");
    configure_downloads(&mut handle, &out_dir).await;

    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let request = BridgeRequest::CatchDownload {
        url: server.url("/skip.zip"),
        filename: Some("skip.zip".into()),
        referer: None,
        user_agent: None,
        cookie: Some(cookie.into()),
    };
    let response = deliver_request(&pipe_name, request, host_exe, false).await;
    assert!(
        matches!(
            &response,
            BridgeResponse::Accepted {
                mode,
                download_id: Some(_),
                ..
            } if mode == "catch"
        ),
        "expected Accepted catch, got {response:?}"
    );

    let snapshot = wait_for(&mut handle, "cancelled catch removed", |snapshot| {
        snapshot.packages.is_empty()
            && snapshot
                .log
                .iter()
                .any(|entry| entry.message.contains("Cancelled browser download"))
    })
    .await;
    assert!(*cancelled_once.lock().unwrap());
    assert!(snapshot.packages.is_empty());
    assert!(!out_dir.join("skip.zip").exists());
    assert!(!snapshot_contains_secret(&snapshot, cookie));
    let hits = directory_contains_secret(&data_dir, "dialog-cancel-cookie-99");
    assert!(hits.is_empty(), "cookie leaked into persisted files: {hits:?}");

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_dialog_still_bypasses_401_without_opening_dialog() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use observerdl_app::catch_dialog::CatchDialogRequest;

    let cookie = "session=dialog-401-cookie-77";
    let server = MockHttpServer::start(MockServerConfig {
        body: b"secret".to_vec(),
        support_ranges: true,
        require_cookie: Some("required=other".to_string()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();

    let opened = Arc::new(AtomicBool::new(false));
    let opened_flag = opened.clone();
    let launcher = Arc::new(move |_req: CatchDialogRequest, _tx: tokio::sync::mpsc::UnboundedSender<UiCommand>| {
        opened_flag.store(true, Ordering::SeqCst);
    });

    let paths = AppPaths::from_data_dir(data_dir.clone());
    let pipe_name = unique_pipe_name();
    let config = CoordinatorConfig::new(paths.clone())
        .with_system_toasts(false)
        .with_bridge_pipe_name(&pipe_name)
        .with_catch_dialog_launcher(launcher);
    let mut handle = CoordinatorHandle::start(config).expect("start coordinator with dialog");
    configure_downloads(&mut handle, &out_dir).await;

    let url = server.url("/locked.zip");
    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let request = BridgeRequest::CatchDownload {
        url: url.clone(),
        filename: Some("locked.zip".into()),
        referer: None,
        user_agent: None,
        cookie: Some(cookie.into()),
    };
    let response = deliver_request(&pipe_name, request, host_exe, false).await;
    match response {
        BridgeResponse::BypassRequired {
            url: returned_url,
            reason,
            ..
        } => {
            assert_eq!(returned_url, url);
            assert!(reason.contains("401"), "unexpected reason: {reason}");
        }
        other => panic!("expected BypassRequired, got {other:?}"),
    }

    assert!(!opened.load(Ordering::SeqCst), "dialog must not open on 401 bypass");
    let hits = directory_contains_secret(&data_dir, "dialog-401-cookie-77");
    assert!(hits.is_empty(), "cookie leaked into persisted files: {hits:?}");

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn burst_concurrent_pipe_requests_never_drop_or_hit_not_found() {
    let dir = tempdir().unwrap();
    let pipe_name = unique_pipe_name();
    let mut handle = start(AppPaths::from_data_dir(dir.path()), &pipe_name);
    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");

    let mut set = tokio::task::JoinSet::new();
    for _ in 0..16 {
        let pipe = pipe_name.clone();
        let host = host_exe.to_path_buf();
        set.spawn(async move { deliver_request(&pipe, BridgeRequest::Ping, &host, false).await });
    }

    let mut ok_count = 0usize;
    while let Some(res) = set.join_next().await {
        let response = res.expect("join burst ping task");
        match response {
            BridgeResponse::Pong { app_name, .. } => {
                assert_eq!(app_name, "ObserverDL");
                ok_count += 1;
            }
            other => panic!("expected Pong during burst, got {other:?}"),
        }
    }
    assert_eq!(ok_count, 16);

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_dialog_queues_concurrent_catches_one_at_a_time() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use observerdl_app::catch_dialog::CatchDialogRequest;

    let payload = vec![0x33u8; 8 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();

    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let seq = Arc::new(AtomicUsize::new(0));
    let in_flight_cb = in_flight.clone();
    let max_cb = max_in_flight.clone();
    let seq_cb = seq.clone();
    let out_dir_cb = out_dir.clone();

    let launcher = Arc::new(
        move |req: CatchDialogRequest, tx: tokio::sync::mpsc::UnboundedSender<UiCommand>| {
            let current = in_flight_cb.fetch_add(1, Ordering::SeqCst) + 1;
            max_cb.fetch_max(current, Ordering::SeqCst);
            let idx = seq_cb.fetch_add(1, Ordering::SeqCst) + 1;
            let in_flight_done = in_flight_cb.clone();
            let dest = out_dir_cb.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                in_flight_done.fetch_sub(1, Ordering::SeqCst);
                let _ = tx.send(UiCommand::ConfirmBrowserCatch {
                    download_id: req.download_id,
                    filename: format!("queued_{idx}.bin"),
                    dest_dir: dest,
                    custom_dest_dir: true,
                    auto_extract: false,
                });
            });
        },
    );

    let paths = AppPaths::from_data_dir(data_dir);
    let pipe_name = unique_pipe_name();
    let config = CoordinatorConfig::new(paths)
        .with_system_toasts(false)
        .with_bridge_pipe_name(&pipe_name)
        .with_catch_dialog_launcher(launcher);
    let mut handle = CoordinatorHandle::start(config).expect("start coordinator with dialog queue");
    configure_downloads(&mut handle, &out_dir).await;

    let mut set = tokio::task::JoinSet::new();
    for i in 1..=3 {
        let pipe = pipe_name.clone();
        let url = server.url(&format!("/item_{i}.bin"));
        set.spawn(async move {
            let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
            deliver_request(
                &pipe,
                BridgeRequest::CatchDownload {
                    url,
                    filename: Some(format!("item_{i}.bin")),
                    referer: None,
                    user_agent: None,
                    cookie: None,
                },
                host_exe,
                false,
            )
            .await
        });
    }

    while let Some(res) = set.join_next().await {
        let response = res.expect("join catch task");
        assert!(
            matches!(
                &response,
                BridgeResponse::Accepted {
                    mode,
                    download_id: Some(_),
                    ..
                } if mode == "catch"
            ),
            "expected Accepted catch, got {response:?}"
        );
    }

    wait_for(&mut handle, "all 3 queued catches completed", |snapshot| {
        snapshot.completed_count() == 3
    })
    .await;

    assert_eq!(
        max_in_flight.load(Ordering::SeqCst),
        1,
        "catch dialogs must open strictly one at a time"
    );
    for idx in 1..=3 {
        assert_eq!(std::fs::read(out_dir.join(format!("queued_{idx}.bin"))).unwrap(), payload);
    }

    handle.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_download_dialog_recovers_when_head_returns_401_and_range_get_succeeds() {
    use std::sync::{Arc, Mutex};
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use observerdl_app::catch_dialog::CatchDialogRequest;

    // Simulates GitHub Releases with logged-in cookies: HEAD redirects to an S3
    // pre-signed GET URL that rejects HEAD with 401 Unauthorized, while GET with
    // Range: bytes=0-0 returns 206 Partial Content and Content-Disposition.
    let payload: Vec<u8> = (0u8..=255).cycle().take(32 * 1024).collect();
    let payload_for_get = payload.clone();
    let app = Router::new().route(
        "/releases/download/v1.0/tool-setup.exe",
        get(move |headers: HeaderMap| {
            let data = payload_for_get.clone();
            async move {
                let total = data.len();
                if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
                    if range == "bytes=0-0" {
                        return (
                            StatusCode::PARTIAL_CONTENT,
                            [
                                (header::CONTENT_RANGE, format!("bytes 0-0/{total}")),
                                (header::ACCEPT_RANGES, "bytes".to_string()),
                                (
                                    header::CONTENT_DISPOSITION,
                                    "attachment; filename=tool-setup.exe".to_string(),
                                ),
                                (
                                    header::CONTENT_TYPE,
                                    "application/octet-stream".to_string(),
                                ),
                            ],
                            data[..1].to_vec(),
                        )
                            .into_response();
                    }
                }
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_LENGTH, total.to_string()),
                        (header::ACCEPT_RANGES, "bytes".to_string()),
                        (
                            header::CONTENT_DISPOSITION,
                            "attachment; filename=tool-setup.exe".to_string(),
                        ),
                        (
                            header::CONTENT_TYPE,
                            "application/octet-stream".to_string(),
                        ),
                    ],
                    data,
                )
                    .into_response()
            }
        })
        .head(|| async { StatusCode::UNAUTHORIZED }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("app-data");
    let out_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&out_dir).unwrap();

    let captured: Arc<Mutex<Vec<CatchDialogRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_cb = captured.clone();
    let out_dir_cb = out_dir.clone();
    let launcher = Arc::new(
        move |req: CatchDialogRequest, tx: tokio::sync::mpsc::UnboundedSender<UiCommand>| {
            captured_cb.lock().unwrap().push(req.clone());
            let _ = tx.send(UiCommand::ConfirmBrowserCatch {
                download_id: req.download_id,
                filename: req.filename,
                dest_dir: out_dir_cb.clone(),
                custom_dest_dir: true,
                auto_extract: false,
            });
        },
    );

    let paths = AppPaths::from_data_dir(data_dir);
    let pipe_name = unique_pipe_name();
    let config = CoordinatorConfig::new(paths)
        .with_system_toasts(false)
        .with_bridge_pipe_name(&pipe_name)
        .with_catch_dialog_launcher(launcher);
    let mut handle = CoordinatorHandle::start(config).expect("start coordinator");
    configure_downloads(&mut handle, &out_dir).await;

    let url = format!("http://{addr}/releases/download/v1.0/tool-setup.exe");
    let host_exe = Path::new(r"C:\ObserverDL\observerdl-native-host.exe");
    let response = deliver_request(
        &pipe_name,
        BridgeRequest::CatchDownload {
            url,
            filename: None,
            referer: Some("https://github.com/".into()),
            user_agent: None,
            cookie: Some("user_session=gh-test".into()),
        },
        host_exe,
        false,
    )
    .await;
    assert!(
        matches!(
            &response,
            BridgeResponse::Accepted {
                mode,
                download_id: Some(_),
                ..
            } if mode == "catch"
        ),
        "HEAD 401 with working Range GET must be Accepted, got {response:?}"
    );

    wait_for(&mut handle, "HEAD-401 fallback download completed", |snapshot| {
        snapshot.completed_count() == 1
    })
    .await;

    let dialogs = captured.lock().unwrap();
    assert_eq!(dialogs.len(), 1);
    assert_eq!(dialogs[0].filename, "tool-setup.exe");
    assert_eq!(dialogs[0].total_bytes, Some(payload.len() as u64));
    assert_eq!(std::fs::read(out_dir.join("tool-setup.exe")).unwrap(), payload);

    handle.shutdown();
}
