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
