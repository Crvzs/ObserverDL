use observerdl_core::db::Database;
use observerdl_core::model::{
    BackendKind, DownloadState, EphemeralRequestHeaders, NewDownload, NewPackage,
};
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferError, TransferRequest};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

#[tokio::test]
async fn test_segmented_download_uses_multiple_connections_and_matches_sha256() {
    let payload: Vec<u8> = (0..(6 * 1024 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"seg-1\"".into()),
        support_ranges: true,
        per_chunk_delay_ms: 5,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "t".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/big.bin"), filename: "big.bin".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let ctx = TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx);
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url: server.url("/big.bin"),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 4,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
            ctx,
        )
        .await
        .unwrap();

    assert!(server.peak_concurrent_requests() >= 2, "must use parallel connections");
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&payload));
    assert!(!final_path.with_extension("bin.part").exists());
}

#[tokio::test]
async fn test_resume_restarts_cleanly_when_etag_changes() {
    let v1: Vec<u8> = vec![0xAA; 4 * 1024 * 1024];
    let v2: Vec<u8> = vec![0xBB; 3 * 1024 * 1024];
    let server = MockHttpServer::start(MockServerConfig {
        body: v1,
        etag: Some("\"v1\"".into()),
        support_ranges: true,
        per_chunk_delay_ms: 15,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "r".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/mut.bin"), filename: "mut.bin".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let cancel = CancellationToken::new();
    let cancel_soon = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        cancel_soon.cancel();
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let res = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/mut.bin"), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
        )
        .await;
    assert!(matches!(res, Err(TransferError::Cancelled)));

    // Mutate remote file before resuming
    server.set_body(v2.clone());
    server.set_etag("\"v2\"");

    let (tx2, _rx2) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/mut.bin"), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx2),
        )
        .await
        .unwrap();
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&v2));
}

#[tokio::test]
async fn test_single_stream_fallback_without_ranges_or_length() {
    let payload: Vec<u8> = (0..512_000u32).map(|i| (i % 199) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: false,
        omit_content_length: true,
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "s".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/stream.dat"), filename: "stream.dat".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/stream.dat"), dest_dir: dir.path().into(), filename: None, max_connections: 8, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&payload));
}

#[tokio::test]
async fn test_adaptive_host_cap_and_drop_recovery() {
    let payload: Vec<u8> = (0..(4 * 1024 * 1024)).map(|i| ((i * 17) % 253) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        max_concurrent_before_429: Some(2),
        drop_after_bytes: Some(200_000),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "f".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/flaky.bin"), filename: "flaky.bin".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/flaky.bin"), dest_dir: dir.path().into(), filename: None, max_connections: 8, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();
    assert_eq!(sha256(&std::fs::read(&final_path).unwrap()), sha256(&payload));
}

#[tokio::test]
async fn test_content_disposition_traversal_is_neutralized_and_ephemeral_cookies_work() {
    let payload = b"secret-report-bytes".to_vec();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        content_disposition: Some("attachment; filename=\"../../CON.pdf\"".into()),
        require_cookie: Some("sid=ok123".into()),
        ..Default::default()
    })
    .await;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db.create_package(&NewPackage { name: "a".into(), dest_dir: dir.path().into(), auto_extract: false }).unwrap();
    let dl = db.add_download(&NewDownload { package_id: pkg, url: server.url("/dl"), filename: "dl".into(), backend: BackendKind::HttpSegmented, state: DownloadState::Queued, total_bytes: None }).unwrap();

    // Without cookie -> AuthRequired(401)
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = HttpSegmentedBackend::new()
        .run(
            TransferRequest { id: dl, url: server.url("/dl"), dest_dir: dir.path().into(), filename: None, max_connections: 2, min_split_bytes: 1_048_576, ephemeral_headers: None },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, TransferError::AuthRequired { status: 401 }));

    // With ephemeral cookie -> succeeds and neutralizes filename
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url: server.url("/dl"),
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 1_048_576,
                ephemeral_headers: Some(EphemeralRequestHeaders {
                    referer: Some(server.url("/")),
                    user_agent: None,
                    cookie: Some("sid=ok123".into()),
                }),
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx2),
        )
        .await
        .unwrap();
    assert!(final_path.starts_with(dir.path()));
    assert_eq!(final_path.file_name().unwrap(), "_CON.pdf");
    assert_eq!(std::fs::read(&final_path).unwrap(), payload);
}

#[tokio::test]
async fn test_head_403_presigned_zip_falls_back_to_get_and_downloads() {
    use axum::http::{header, Method, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::any;
    use axum::Router;

    let payload = b"PK\x03\x04fake-zip-archive-body-1234567890".to_vec();
    let body_for_handler = payload.clone();
    let app = Router::new().route(
        "/signed-archive",
        any(move |method: Method| {
            let body = body_for_handler.clone();
            async move {
                if method == Method::HEAD {
                    return (StatusCode::FORBIDDEN, "HEAD denied on signed GET URL")
                        .into_response();
                }
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "application/zip"),
                        (
                            header::CONTENT_DISPOSITION,
                            "attachment; filename=\"bundle.zip\"",
                        ),
                    ],
                    body,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let url = format!("http://{addr}/signed-archive");
    let pkg = db
        .create_package(&NewPackage {
            name: "z".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: url.clone(),
            filename: "signed-archive".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url,
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 4,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(final_path.file_name().unwrap(), "bundle.zip");
    assert_eq!(std::fs::read(&final_path).unwrap(), payload);
    server_task.abort();
}

#[tokio::test]
async fn test_head_zero_content_length_image_downloads_full_body_with_mime_extension() {
    use axum::http::{header, Method, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::any;
    use axum::Router;

    let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4, 5, 6];
    let body_for_handler = png_bytes.clone();
    let app = Router::new().route(
        "/photo-42",
        any(move |method: Method| {
            let body = body_for_handler.clone();
            async move {
                if method == Method::HEAD {
                    return (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, "image/png"),
                            (header::CONTENT_LENGTH, "0"),
                            (header::ACCEPT_RANGES, "bytes"),
                        ],
                        Vec::<u8>::new(),
                    )
                        .into_response();
                }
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
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let url = format!("http://{addr}/photo-42");
    let pkg = db
        .create_package(&NewPackage {
            name: "img".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: url.clone(),
            filename: "photo-42".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url,
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 4,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .unwrap();

    assert_eq!(final_path.file_name().unwrap(), "photo-42.png");
    assert_eq!(std::fs::read(&final_path).unwrap(), png_bytes);
    server_task.abort();
}

#[tokio::test]
async fn test_segmented_403_concurrency_cap_steps_down_and_completes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::{header, HeaderMap, Method, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::any;
    use axum::Router;

    struct ActiveGuard(Arc<AtomicUsize>);
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    let payload: Vec<u8> = (0..(4 * 1024 * 1024))
        .map(|i| ((i * 29 + 7) % 251) as u8)
        .collect();
    let payload_for_handler = Arc::new(payload.clone());
    let active = Arc::new(AtomicUsize::new(0));
    let rejected_403 = Arc::new(AtomicUsize::new(0));
    let active_for_handler = Arc::clone(&active);
    let rejected_for_handler = Arc::clone(&rejected_403);

    let app = Router::new().route(
        "/All_DLC_4.4.1.7z",
        any(move |method: Method, headers: HeaderMap| {
            let body = Arc::clone(&payload_for_handler);
            let active = Arc::clone(&active_for_handler);
            let rejected = Arc::clone(&rejected_for_handler);
            async move {
                if method == Method::HEAD {
                    return (
                        StatusCode::OK,
                        [
                            (header::ACCEPT_RANGES, "bytes".to_string()),
                            (header::CONTENT_LENGTH, body.len().to_string()),
                        ],
                        Vec::<u8>::new(),
                    )
                        .into_response();
                }

                let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                let _guard = ActiveGuard(active);
                if current > 3 {
                    rejected.fetch_add(1, Ordering::SeqCst);
                    return (StatusCode::FORBIDDEN, "too many concurrent connections")
                        .into_response();
                }

                tokio::time::sleep(std::time::Duration::from_millis(25)).await;

                if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
                    if let Some(spec) = range.strip_prefix("bytes=") {
                        if let Some((start_s, end_s)) = spec.split_once('-') {
                            let start: usize = start_s.parse().unwrap_or(0);
                            let end: usize = end_s
                                .parse::<usize>()
                                .unwrap_or(body.len() - 1)
                                .min(body.len() - 1);
                            let slice = body[start..=end].to_vec();
                            return (
                                StatusCode::PARTIAL_CONTENT,
                                [
                                    (header::ACCEPT_RANGES, "bytes".to_string()),
                                    (header::CONTENT_LENGTH, slice.len().to_string()),
                                    (
                                        header::CONTENT_RANGE,
                                        format!("bytes {start}-{end}/{}", body.len()),
                                    ),
                                ],
                                slice,
                            )
                                .into_response();
                        }
                    }
                }

                (
                    StatusCode::OK,
                    [
                        (header::ACCEPT_RANGES, "bytes".to_string()),
                        (header::CONTENT_LENGTH, body.len().to_string()),
                    ],
                    (*body).clone(),
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let url = format!("http://{addr}/All_DLC_4.4.1.7z");
    let pkg = db
        .create_package(&NewPackage {
            name: "pixeldrain".into(),
            dest_dir: dir.path().into(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: url.clone(),
            filename: "All_DLC_4.4.1.7z".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let final_path = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl,
                url,
                dest_dir: dir.path().into(),
                filename: None,
                max_connections: 8,
                min_split_bytes: 512 * 1024,
                ephemeral_headers: None,
            },
            TransferContext::new(db, SpeedLimiter::new(None), CancellationToken::new(), tx),
        )
        .await
        .expect("403 concurrency cap should step down and complete cleanly");

    assert!(
        rejected_403.load(Ordering::SeqCst) > 0,
        "test must exercise server-side 403 concurrency limit"
    );
    assert_eq!(
        sha256(&std::fs::read(&final_path).unwrap()),
        sha256(&payload)
    );
    server_task.abort();
}
