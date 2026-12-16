use observerdl_core::db::Database;
use observerdl_core::model::{BackendKind, DownloadState, NewDownload, NewPackage};
use observerdl_engine::backend::{
    TransferBackend, TransferContext, TransferError, TransferEvent, TransferRequest,
};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::mega::mock_mega::{MockHttpProxy, MockMegaConfig, MockMegaServer};
use observerdl_engine::mega::MegaBackend;
use observerdl_engine::netwatch::NetworkChangeWatcher;
use observerdl_engine::proxy::ProxyPool;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_mega_parallel_encrypted_download_verifies_sha256_and_mac() {
    let plaintext: Vec<u8> = (0..(3 * 1024 * 1024))
        .map(|i| ((i * 37) % 251) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "archive-track.flac".into(),
        plaintext: plaintext.clone(),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "mega".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.file_url(),
            filename: "pending".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let backend = MegaBackend::with_api_base(
        server.api_url(),
        ProxyPool::empty(),
        NetworkChangeWatcher::start().unwrap(),
    );
    let out = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 4,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(out.file_name().unwrap(), "archive-track.flac");
    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&plaintext)
    );
}

#[tokio::test]
async fn test_mega_509_pauses_quota_and_resumes_on_network_change() {
    let plaintext: Vec<u8> = (0..(2 * 1024 * 1024))
        .map(|i| ((i * 19) % 247) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "quota.bin".into(),
        plaintext: plaintext.clone(),
        quota_509_after_bytes: Some(512 * 1024),
        ..Default::default()
    })
    .await;

    let watcher = NetworkChangeWatcher::start().unwrap();
    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "q".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.file_url(),
            filename: "quota.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher_trigger = watcher.clone();
    let server_reset = server.clone();
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, TransferEvent::PausedQuota) {
                server_reset.clear_quota_509();
                watcher_trigger.notify_for_test();
                break;
            }
        }
    });

    let backend = MegaBackend::with_api_base(server.api_url(), ProxyPool::empty(), watcher);
    let out = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(
                db.clone(),
                SpeedLimiter::new(None),
                CancellationToken::new(),
                tx,
            ),
        )
        .await
        .unwrap();

    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&plaintext)
    );
    assert_eq!(
        db.get_download(dl).unwrap().unwrap().state,
        DownloadState::Completed
    );
}

#[tokio::test]
async fn test_mega_509_rotates_through_byo_proxy_pool_without_pausing() {
    let plaintext: Vec<u8> = (0..(2 * 1024 * 1024))
        .map(|i| ((i * 11) % 251) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "proxied.bin".into(),
        plaintext: plaintext.clone(),
        ..Default::default()
    })
    .await;

    // Proxy 1 returns HTTP 509 (exhausted IP); Proxy 2 forwards cleanly to MockMegaServer
    let proxy_509 = MockHttpProxy::start_always_509().await;
    let proxy_ok = MockHttpProxy::start_forwarding().await;
    let pool = ProxyPool::from_raw_urls(
        &[proxy_509.url(), proxy_ok.url()],
        Duration::from_secs(30),
    )
    .unwrap();

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "p".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.file_url(),
            filename: "proxied.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let backend = MegaBackend::with_api_base(
        server.api_url(),
        pool.clone(),
        NetworkChangeWatcher::start().unwrap(),
    )
    .with_wait_on_quota(false);
    let out = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&plaintext)
    );
    assert_eq!(
        pool.healthy_count(),
        1,
        "509 proxy must be benched in cooldown"
    );
    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(ev, TransferEvent::PausedQuota),
            "healthy backup proxy should prevent PausedQuota"
        );
    }
}

#[tokio::test]
async fn test_http_segmented_backend_routes_through_proxy_pool_and_rotates_on_509() {
    let payload: Vec<u8> = (0..(1536 * 1024))
        .map(|i| ((i * 23) % 251) as u8)
        .collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"proxied-http-v1\"".into()),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let proxy_509 = MockHttpProxy::start_always_509().await;
    let proxy_ok = MockHttpProxy::start_forwarding().await;
    let pool = ProxyPool::from_raw_urls(
        &[proxy_509.url(), proxy_ok.url()],
        Duration::from_secs(30),
    )
    .unwrap();

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "http-proxy".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.url("/payload.bin"),
            filename: "payload.bin".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let backend = HttpSegmentedBackend::with_proxy_pool(Some(pool.clone()));
    let out = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.url("/payload.bin"),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&payload)
    );
    assert_eq!(pool.healthy_count(), 1);
    assert!(proxy_ok.request_count() >= 2);
}

#[tokio::test]
async fn test_mega_wait_on_quota_false_returns_quota_exceeded_immediately() {
    let plaintext: Vec<u8> = (0..(1024 * 1024))
        .map(|i| ((i * 7) % 251) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "nowait.bin".into(),
        plaintext,
        quota_509_after_bytes: Some(0),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "nw".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.file_url(),
            filename: "nowait.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let backend = MegaBackend::with_api_base(
        server.api_url(),
        ProxyPool::empty(),
        NetworkChangeWatcher::start().unwrap(),
    )
    .with_wait_on_quota(false);
    let err = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(
                db.clone(),
                SpeedLimiter::new(None),
                CancellationToken::new(),
                tx,
            ),
        )
        .await
        .unwrap_err();

    assert!(matches!(err, TransferError::QuotaExceeded));
    assert_eq!(
        db.get_download(dl).unwrap().unwrap().state,
        DownloadState::PausedQuota
    );
    let mut saw_paused_quota = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, TransferEvent::PausedQuota) {
            saw_paused_quota = true;
        }
        assert!(!matches!(ev, TransferEvent::Failed(_)));
    }
    assert!(saw_paused_quota);
}

#[tokio::test]
async fn test_mega_mac_mismatch_fails_without_finalizing() {
    let plaintext: Vec<u8> = (0..(1024 * 1024))
        .map(|i| ((i * 13) % 251) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "corrupt.bin".into(),
        plaintext,
        corrupt_ciphertext_at: Some(12_345),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "mac".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.file_url(),
            filename: "corrupt.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let backend = MegaBackend::with_api_base(
        server.api_url(),
        ProxyPool::empty(),
        NetworkChangeWatcher::start().unwrap(),
    );
    let err = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(
                db.clone(),
                SpeedLimiter::new(None),
                CancellationToken::new(),
                tx,
            ),
        )
        .await
        .unwrap_err();

    assert!(matches!(err, TransferError::Network(ref msg) if msg.contains("MAC")));
    assert!(!dir.path().join("corrupt.bin").exists());
    assert_eq!(
        db.get_download(dl).unwrap().unwrap().state,
        DownloadState::Failed
    );
}

#[tokio::test]
async fn test_mega_resume_validates_part_length_and_restarts_when_truncated() {
    let plaintext: Vec<u8> = (0..(3 * 1024 * 1024))
        .map(|i| ((i * 29) % 247) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "trunc-mega.bin".into(),
        plaintext: plaintext.clone(),
        per_chunk_delay_ms: 15,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "trunc-mega".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: server.file_url(),
            filename: "trunc-mega.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let cancel = CancellationToken::new();
    let cancel_soon = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel_soon.cancel();
    });

    let backend = MegaBackend::with_api_base(
        server.api_url(),
        ProxyPool::empty(),
        NetworkChangeWatcher::start().unwrap(),
    );
    let (tx, _rx) = mpsc::unbounded_channel();
    let res = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
        )
        .await;
    assert!(matches!(res, Err(TransferError::Cancelled)));

    let part_path = dir.path().join("trunc-mega.bin.part");
    assert!(part_path.exists());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&part_path)
        .unwrap()
        .set_len(128)
        .unwrap();

    let (tx2, _rx2) = mpsc::unbounded_channel();
    let out = backend
        .run(
            TransferRequest {
                id: dl,
                url: server.file_url(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(
                db.clone(),
                SpeedLimiter::new(None),
                CancellationToken::new(),
                tx2,
            ),
        )
        .await
        .unwrap();

    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&plaintext)
    );
}

#[tokio::test]
async fn test_mega_resolve_folder_links_and_download_child_without_gzip() {
    let plaintext: Vec<u8> = (0..(1024 * 1024))
        .map(|i| ((i * 41) % 251) as u8)
        .collect();
    let server = MockMegaServer::start(MockMegaConfig {
        filename: "folder-track.flac".into(),
        plaintext: plaintext.clone(),
        ..Default::default()
    })
    .await;

    let proxy_ok = MockHttpProxy::start_forwarding().await;
    let pool = ProxyPool::from_raw_urls(&[proxy_ok.url()], Duration::from_secs(30)).unwrap();
    let backend = MegaBackend::with_api_base(
        server.api_url(),
        pool,
        NetworkChangeWatcher::start().unwrap(),
    );

    assert_eq!(backend.kind(), BackendKind::Mega);
    assert!(backend.can_handle(&server.folder_url()));
    assert!(!backend.can_handle("https://example.com/file.bin"));

    let resolved_folder = backend
        .resolve_folder_links(&server.folder_url())
        .await
        .unwrap();
    assert_eq!(resolved_folder.root_name, "MockRelease");
    assert_eq!(resolved_folder.files.len(), 1);
    let child = &resolved_folder.files[0];

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: resolved_folder.root_name.clone(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: child.internal_url.clone(),
            filename: "folder-track.flac".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: Some(child.size),
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let out = backend
        .run(
            TransferRequest {
                id: dl,
                url: child.internal_url.clone(),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(out.file_name().unwrap(), "folder-track.flac");
    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&plaintext)
    );
    assert!(proxy_ok.request_count() >= 1);
    for hdr in server.observed_accept_encodings().into_iter().flatten() {
        let lower = hdr.to_ascii_lowercase();
        assert!(!lower.contains("gzip") && !lower.contains("deflate"));
    }
}

#[tokio::test]
async fn test_mega_200_ok_on_nonzero_range_rejects_and_rotates_broken_proxy() {
    let plaintext: Vec<u8> = (0..(2 * 1024 * 1024))
        .map(|i| ((i * 17) % 251) as u8)
        .collect();

    // 1. Direct CDN ignoring Range on non-zero segment offset must fail with RangeNotSupported
    //    and never finalize corrupt CTR-misaligned bytes.
    let direct_server = MockMegaServer::start(MockMegaConfig {
        filename: "no-range.bin".into(),
        plaintext: plaintext.clone(),
        ignore_range_on_cdn: true,
        ..Default::default()
    })
    .await;

    let dir1 = tempdir().unwrap();
    let db1 = Arc::new(Database::open(&dir1.path().join("state.db")).unwrap());
    let pkg1 = db1
        .create_package(&NewPackage {
            name: "norange".into(),
            dest_dir: dir1.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl1 = db1
        .add_download(&NewDownload {
            package_id: pkg1,
            url: direct_server.file_url(),
            filename: "no-range.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx1, _rx1) = mpsc::unbounded_channel();
    let direct_backend = MegaBackend::with_api_base(
        direct_server.api_url(),
        ProxyPool::empty(),
        NetworkChangeWatcher::start().unwrap(),
    );
    let err = direct_backend
        .run(
            TransferRequest {
                id: dl1,
                url: direct_server.file_url(),
                dest_dir: dir1.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(
                db1.clone(),
                SpeedLimiter::new(None),
                CancellationToken::new(),
                tx1,
            ),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, TransferError::RangeNotSupported));
    assert!(!dir1.path().join("no-range.bin").exists());
    assert_eq!(
        db1.get_download(dl1).unwrap().unwrap().state,
        DownloadState::Failed
    );

    // 2. Proxy stripping Range on non-zero segment offset must be benched and rotated to healthy proxy.
    let ok_server = MockMegaServer::start(MockMegaConfig {
        filename: "proxy-range.bin".into(),
        plaintext: plaintext.clone(),
        ..Default::default()
    })
    .await;
    let proxy_strip_1 = MockHttpProxy::start_stripping_range().await;
    let proxy_strip_2 = MockHttpProxy::start_stripping_range().await;
    let proxy_ok = MockHttpProxy::start_forwarding().await;
    let pool = ProxyPool::from_raw_urls(
        &[proxy_strip_1.url(), proxy_strip_2.url(), proxy_ok.url()],
        Duration::from_secs(30),
    )
    .unwrap();

    let dir2 = tempdir().unwrap();
    let db2 = Arc::new(Database::open(&dir2.path().join("state.db")).unwrap());
    let pkg2 = db2
        .create_package(&NewPackage {
            name: "proxyrange".into(),
            dest_dir: dir2.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl2 = db2
        .add_download(&NewDownload {
            package_id: pkg2,
            url: ok_server.file_url(),
            filename: "proxy-range.bin".into(),
            backend: BackendKind::Mega,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx2, _rx2) = mpsc::unbounded_channel();
    let proxied_backend = MegaBackend::with_api_base(
        ok_server.api_url(),
        pool.clone(),
        NetworkChangeWatcher::start().unwrap(),
    )
    .with_wait_on_quota(false);
    let out = proxied_backend
        .run(
            TransferRequest {
                id: dl2,
                url: ok_server.file_url(),
                dest_dir: dir2.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db2, SpeedLimiter::new(None), CancellationToken::new(), tx2),
        )
        .await
        .unwrap();

    assert_eq!(
        Sha256::digest(std::fs::read(&out).unwrap()),
        Sha256::digest(&plaintext)
    );
    assert!(
        pool.healthy_count() <= 2,
        "range-stripping proxy serving non-zero offset must be benched"
    );
    assert!(proxy_ok.request_count() >= 1);
}
