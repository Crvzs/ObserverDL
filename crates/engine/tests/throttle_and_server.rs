use std::sync::Arc;
use std::time::Instant;

use futures_util::future::join_all;
use observerdl_core::db::Database;
use observerdl_core::model::{DownloadId, EphemeralRequestHeaders};
use observerdl_engine::backend::{TransferContext, TransferError, TransferEvent, TransferRequest};
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_speed_limiter_paces_bytes_within_bounds() {
    let limiter = SpeedLimiter::new(Some(200_000)); // 200 KB/s
    let start = Instant::now();
    for _ in 0..4 {
        limiter.acquire(25_000).await; // 100 KB total
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() >= 250,
        "expected throttling, got {elapsed:?}"
    );
}

#[tokio::test]
async fn test_speed_limiter_unlimited_and_dynamic_set_limit() {
    let limiter = SpeedLimiter::new(None);
    let start = Instant::now();
    limiter.acquire(10_000_000).await;
    assert!(
        start.elapsed().as_millis() < 50,
        "unlimited limiter should return immediately"
    );

    limiter.set_limit(Some(200_000));
    let throttled_start = Instant::now();
    for _ in 0..4 {
        limiter.acquire(25_000).await;
    }
    assert!(
        throttled_start.elapsed().as_millis() >= 250,
        "expected throttling after set_limit(Some)"
    );

    limiter.set_limit(None);
    let reset_start = Instant::now();
    limiter.acquire(10_000_000).await;
    assert!(
        reset_start.elapsed().as_millis() < 50,
        "expected immediate return after set_limit(None)"
    );
}

#[tokio::test]
async fn test_mock_server_supports_ranges_if_range_and_concurrency_cap() {
    let payload: Vec<u8> = (0..65_536u32).map(|i| (i % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"v1\"".into()),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();
    let resp = client
        .get(server.url("/file.bin"))
        .header("Range", "bytes=0-1023")
        .header("If-Range", "\"v1\"")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 206);
    assert_eq!(resp.bytes().await.unwrap().len(), 1024);

    let stale = client
        .get(server.url("/file.bin"))
        .header("Range", "bytes=0-1023")
        .header("If-Range", "\"old\"")
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 200);
    assert_eq!(stale.bytes().await.unwrap().len(), payload.len());
}

#[tokio::test]
async fn test_mock_server_concurrency_cap_429_and_peak_tracking() {
    let payload = vec![0xABu8; 256 * 1024]; // 4 x 64 KiB chunks
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        per_chunk_delay_ms: 40,
        max_concurrent_before_429: Some(2),
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();
    let futs = (0..4).map(|_| {
        let client = client.clone();
        let url = server.url("/concurrent.bin");
        async move {
            let resp = client.get(url).send().await.unwrap();
            let status = resp.status();
            let bytes = resp.bytes().await.unwrap();
            (status.as_u16(), bytes.len())
        }
    });
    let results = join_all(futs).await;

    let ok_count = results.iter().filter(|(s, _)| *s == 200).count();
    let too_many_count = results.iter().filter(|(s, _)| *s == 429).count();
    assert_eq!(ok_count, 2, "expected 2 accepted requests: {results:?}");
    assert_eq!(too_many_count, 2, "expected 2 429 responses: {results:?}");
    assert_eq!(server.peak_concurrent_requests(), 2);
}

#[tokio::test]
async fn test_mock_server_head_metadata_and_omit_content_length() {
    let payload = b"hello world payload".to_vec();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"etag-123\"".into()),
        last_modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".into()),
        content_disposition: Some("attachment; filename=\"demo.txt\"".into()),
        support_ranges: true,
        omit_content_length: false,
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();
    let head = client.head(server.url("/demo.txt")).send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers().get("etag").unwrap(), "\"etag-123\"");
    assert_eq!(
        head.headers().get("last-modified").unwrap(),
        "Wed, 21 Oct 2015 07:28:00 GMT"
    );
    assert_eq!(
        head.headers().get("content-disposition").unwrap(),
        "attachment; filename=\"demo.txt\""
    );
    assert_eq!(head.headers().get("accept-ranges").unwrap(), "bytes");
    assert_eq!(
        head.headers().get("content-length").unwrap(),
        &payload.len().to_string()
    );

    let chunked_server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        omit_content_length: true,
        ..Default::default()
    })
    .await;

    let chunked_head = client
        .head(chunked_server.url("/stream"))
        .send()
        .await
        .unwrap();
    assert_eq!(chunked_head.status(), 200);
    assert!(chunked_head.headers().get("content-length").is_none());

    let chunked_get = client
        .get(chunked_server.url("/stream"))
        .send()
        .await
        .unwrap();
    assert_eq!(chunked_get.status(), 200);
    assert_eq!(chunked_get.content_length(), None);
    assert_eq!(chunked_get.bytes().await.unwrap(), payload);
}

#[tokio::test]
async fn test_mock_server_cookie_auth_and_drop_once() {
    let payload: Vec<u8> = (0..65_536u32).map(|i| (i % 199) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        require_cookie: Some("session=abc123".into()),
        drop_after_bytes: Some(1024),
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();

    let unauth = client.get(server.url("/protected")).send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let wrong = client
        .get(server.url("/protected"))
        .header("Cookie", "session=wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);

    // First authorized request drops mid-stream after 1024 bytes.
    let first = client
        .get(server.url("/protected"))
        .header("Cookie", "session=abc123")
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 200);
    assert!(
        first.bytes().await.is_err(),
        "expected mid-stream socket drop on first attempt"
    );

    // Retry succeeds cleanly with full payload.
    let retry = client
        .get(server.url("/protected"))
        .header("Cookie", "other=1; session=abc123")
        .send()
        .await
        .unwrap();
    assert_eq!(retry.status(), 200);
    assert_eq!(retry.bytes().await.unwrap().as_ref(), payload.as_slice());
}

#[tokio::test]
async fn test_mock_server_drop_after_bytes_does_not_fire_at_exact_eof() {
    let payload: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        drop_after_bytes: Some(1024),
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();

    // Exact-length range (1024 == drop_after_bytes) has no remaining chunks after 1024 bytes,
    // so it must complete without firing a spurious drop after the final byte.
    let exact = client
        .get(server.url("/exact"))
        .header("Range", "bytes=0-1023")
        .send()
        .await
        .unwrap();
    assert_eq!(exact.status(), 206);
    assert_eq!(exact.bytes().await.unwrap().as_ref(), &payload[..1024]);

    // A subsequent larger request still hits the one-time mid-stream drop after 1024 bytes.
    let larger = client
        .get(server.url("/exact"))
        .header("Range", "bytes=0-2047")
        .send()
        .await
        .unwrap();
    assert_eq!(larger.status(), 206);
    assert!(
        larger.bytes().await.is_err(),
        "expected mid-stream drop when remaining bytes follow drop_after_bytes"
    );

    // Retry succeeds with all 2048 bytes.
    let retry = client
        .get(server.url("/exact"))
        .header("Range", "bytes=0-2047")
        .send()
        .await
        .unwrap();
    assert_eq!(retry.status(), 206);
    assert_eq!(retry.bytes().await.unwrap().as_ref(), &payload[..2048]);
}

#[tokio::test]
async fn test_mock_server_runtime_mutation_and_no_ranges() {
    let server = MockHttpServer::start(MockServerConfig {
        body: b"initial".to_vec(),
        etag: Some("\"v1\"".into()),
        support_ranges: false,
        ..Default::default()
    })
    .await;

    let client = reqwest::Client::new();
    let resp = client
        .get(server.url("/item"))
        .header("Range", "bytes=0-2")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("accept-ranges").unwrap(), "none");
    assert_eq!(resp.bytes().await.unwrap().as_ref(), b"initial");

    server.set_etag("\"v2\"");
    server.set_body(b"updated-body".to_vec());

    let updated = client.get(server.url("/item")).send().await.unwrap();
    assert_eq!(updated.headers().get("etag").unwrap(), "\"v2\"");
    assert_eq!(updated.bytes().await.unwrap().as_ref(), b"updated-body");
}

#[test]
fn test_transfer_context_and_types_construct_cleanly() {
    let dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let limiter = SpeedLimiter::new(None);
    let cancel = CancellationToken::new();
    let (tx, _rx) = mpsc::unbounded_channel::<TransferEvent>();

    let ctx = TransferContext::new(db, limiter, cancel, tx);
    assert!(!ctx.cancel.is_cancelled());

    let req = TransferRequest {
        id: DownloadId(1),
        url: "https://example.com/archive.zip".into(),
        dest_dir: dir.path().to_path_buf(),
        filename: Some("archive.zip".into()),
        max_connections: 4,
        min_split_bytes: 1_048_576,
        ephemeral_headers: Some(EphemeralRequestHeaders {
            referer: Some("https://example.com".into()),
            user_agent: None,
            cookie: Some("secret=1".into()),
        }),
    };
    assert_eq!(req.id, DownloadId(1));

    let err = TransferError::AuthRequired { status: 401 };
    assert!(err.to_string().contains("401"));
}
