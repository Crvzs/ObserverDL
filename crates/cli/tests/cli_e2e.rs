use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use ed25519_dalek::SigningKey;
use observerdl_core::db::Database;
use observerdl_core::model::{BackendKind, DownloadState, NewDownload, NewPackage};
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferError, TransferRequest};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use observerdl_resolvers::{
    build_bundle_tarball, encode_signature_hex, sha256_hex, sign_manifest_bytes,
    verifying_key_hex, ScriptEntry, SignedManifest, ToolEntry,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_check_and_download_e2e() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");

    // Verify --check works without --data-dir and prints branding + path info.
    let check = Command::new(bin).arg("--check").output().unwrap();
    assert!(check.status.success());
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(stdout.contains("ObserverDL"));

    // Verify --check also works with --data-dir rooted at a temporary directory.
    let data_dir = tempdir().unwrap();
    let check_custom = Command::new(bin)
        .args([
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "--check",
        ])
        .output()
        .unwrap();
    assert!(check_custom.status.success());
    let custom_stdout = String::from_utf8_lossy(&check_custom.stdout);
    assert!(custom_stdout.contains("ObserverDL"));
    assert!(custom_stdout.contains(data_dir.path().to_str().unwrap()));

    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 241) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let out_dir = tempdir().unwrap();
    let status = Command::new(bin)
        .args([
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "download",
            &server.url("/sample.bin"),
            "--output-dir",
            out_dir.path().to_str().unwrap(),
            "--connections",
            "4",
        ])
        .status()
        .unwrap();
    assert!(status.success());

    let downloaded = std::fs::read(out_dir.path().join("sample.bin")).unwrap();
    assert_eq!(Sha256::digest(&downloaded), Sha256::digest(&payload));

    let status_out = Command::new(bin)
        .args(["--data-dir", data_dir.path().to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_text.contains("sample.bin"));
    assert!(status_text.contains("completed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_resume_paused_download_e2e() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let payload: Vec<u8> = (0..(3 * 1024 * 1024)).map(|i| ((i * 17) % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        etag: Some("\"resume-e2e\"".into()),
        support_ranges: true,
        per_chunk_delay_ms: 15,
        ..Default::default()
    })
    .await;

    let data_dir = tempdir().unwrap();
    let out_dir = tempdir().unwrap();
    let db = Arc::new(Database::open(&data_dir.path().join("state.db")).unwrap());
    let pkg_id = db
        .create_package(&NewPackage {
            name: "cli-resume".into(),
            dest_dir: out_dir.path().to_path_buf(),
            auto_extract: false,
        })
        .unwrap();
    let dl_id = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: server.url("/resume.bin"),
            filename: "resume.bin".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();

    let cancel = CancellationToken::new();
    let cancel_soon = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        cancel_soon.cancel();
    });

    let (tx, _rx) = mpsc::unbounded_channel();
    let res = HttpSegmentedBackend::new()
        .run(
            TransferRequest {
                id: dl_id,
                url: server.url("/resume.bin"),
                dest_dir: out_dir.path().to_path_buf(),
                filename: None,
                max_connections: 2,
                min_split_bytes: 1_048_576,
                ephemeral_headers: None,
            },
            TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx),
        )
        .await;
    assert!(matches!(res, Err(TransferError::Cancelled)));
    drop(db);

    let resume_status = Command::new(bin)
        .args([
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "resume",
            &dl_id.0.to_string(),
        ])
        .status()
        .unwrap();
    assert!(resume_status.success());

    let downloaded = std::fs::read(out_dir.path().join("resume.bin")).unwrap();
    assert_eq!(Sha256::digest(&downloaded), Sha256::digest(&payload));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_error_exits_and_speed_limit() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let data_dir = tempdir().unwrap();

    // Missing subcommand and missing --check must exit non-zero.
    let no_args = Command::new(bin)
        .args(["--data-dir", data_dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!no_args.status.success());

    // Unsupported URL scheme must exit non-zero.
    let out_dir = tempdir().unwrap();
    let bad_url = Command::new(bin)
        .args([
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "download",
            "ftp://example.invalid/file.bin",
            "--output-dir",
            out_dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_url.status.success());

    // Resuming a non-existent download ID must exit non-zero.
    let missing_resume = Command::new(bin)
        .args([
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "resume",
            "9999",
        ])
        .output()
        .unwrap();
    assert!(!missing_resume.status.success());

    // Speed-limited download completes with exact SHA-256.
    let payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    let server = MockHttpServer::start(MockServerConfig {
        body: payload.clone(),
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let limited = Command::new(bin)
        .args([
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "download",
            &server.url("/throttled.bin"),
            "--output-dir",
            out_dir.path().to_str().unwrap(),
            "--connections",
            "2",
            "--speed-limit-kbps",
            "1024",
        ])
        .status()
        .unwrap();
    assert!(limited.success());

    let downloaded = std::fs::read(out_dir.path().join("throttled.bin")).unwrap();
    assert_eq!(Sha256::digest(&downloaded), Sha256::digest(&payload));
}

#[test]
fn test_cli_proxies_masks_password_and_persists_dpapi() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let data_dir = tempdir().unwrap();
    let data_arg = data_dir.path().to_str().unwrap();

    let add_out = Command::new(bin)
        .args([
            "--data-dir",
            data_arg,
            "proxies",
            "add",
            "socks5://bob:my-secret-pw@127.0.0.1:1080",
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "proxies add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_stdout = String::from_utf8_lossy(&add_out.stdout);
    assert!(add_stdout.contains("<redacted>"));
    assert!(!add_stdout.contains("my-secret-pw"));

    // Invalid proxy URL with password must fail without leaking plaintext password to stdout or stderr.
    let bad_add = Command::new(bin)
        .args([
            "--data-dir",
            data_arg,
            "proxies",
            "add",
            "ftp://bob:err-secret-pw@127.0.0.1:1080",
        ])
        .output()
        .unwrap();
    assert!(!bad_add.status.success());
    assert!(!String::from_utf8_lossy(&bad_add.stdout).contains("err-secret-pw"));
    assert!(!String::from_utf8_lossy(&bad_add.stderr).contains("err-secret-pw"));

    let settings_json = std::fs::read_to_string(data_dir.path().join("settings.json")).unwrap();
    assert!(!settings_json.contains("my-secret-pw"));

    let list_out = Command::new(bin)
        .args(["--data-dir", data_arg, "proxies", "list"])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("<redacted>"));
    assert!(list_stdout.contains("127.0.0.1:1080"));
    assert!(!list_stdout.contains("my-secret-pw"));

    let clear_out = Command::new(bin)
        .args(["--data-dir", data_arg, "proxies", "clear"])
        .output()
        .unwrap();
    assert!(clear_out.status.success());

    let empty_list = Command::new(bin)
        .args(["--data-dir", data_arg, "proxies", "list"])
        .output()
        .unwrap();
    assert!(empty_list.status.success());
    let empty_stdout = String::from_utf8_lossy(&empty_list.stdout);
    assert!(!empty_stdout.contains("<redacted>"));
    assert!(!empty_stdout.contains("127.0.0.1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_download_zip_and_extract_with_password_e2e() {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{AesMode, ZipWriter};

    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let plaintext = b"observerdl m2 encrypted zip payload";

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, "secret");
        zw.start_file("secret-note.txt", opts).unwrap();
        zw.write_all(plaintext).unwrap();
        zw.finish().unwrap();
    }
    let zip_bytes = cursor.into_inner();

    let server = MockHttpServer::start(MockServerConfig {
        body: zip_bytes,
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let data_dir = tempdir().unwrap();
    let out_dir = tempdir().unwrap();
    let data_arg = data_dir.path().to_str().unwrap();
    let out_arg = out_dir.path().to_str().unwrap();

    let dl_out = Command::new(bin)
        .args([
            "--data-dir",
            data_arg,
            "download",
            &server.url("/locked.zip"),
            "--output-dir",
            out_arg,
            "--auto-extract",
        ])
        .output()
        .unwrap();
    assert!(
        dl_out.status.success(),
        "download --auto-extract should exit 0 on PasswordNeeded, stderr={}",
        String::from_utf8_lossy(&dl_out.stderr)
    );
    assert!(out_dir.path().join("locked.zip").exists());
    assert!(!out_dir.path().join("locked").join("secret-note.txt").exists());

    let status_out = Command::new(bin)
        .args(["--data-dir", data_arg, "status"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    assert!(
        status_text.contains("password_needed"),
        "expected password_needed in status, got:\n{status_text}"
    );

    let extract_out = Command::new(bin)
        .args([
            "--data-dir",
            data_arg,
            "extract",
            "1",
            "--password",
            "secret",
            "--delete-archives",
        ])
        .output()
        .unwrap();
    assert!(
        extract_out.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&extract_out.stderr)
    );

    let extracted = std::fs::read(out_dir.path().join("locked").join("secret-note.txt")).unwrap();
    assert_eq!(extracted, plaintext);
    assert!(
        !out_dir.path().join("locked.zip").exists(),
        "locked.zip should be deleted when --delete-archives is set"
    );

    let final_status = Command::new(bin)
        .args(["--data-dir", data_arg, "status"])
        .output()
        .unwrap();
    assert!(final_status.status.success());
    let final_status_text = String::from_utf8_lossy(&final_status.stdout);
    assert!(final_status_text.contains("completed"));
    assert!(!final_status_text.contains("password_needed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_extract_unencrypted_zip_without_auto_extract_e2e() {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let plaintext = b"observerdl manual extract without auto-extract flag";

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        zw.start_file("readme.txt", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(plaintext).unwrap();
        zw.finish().unwrap();
    }
    let zip_bytes = cursor.into_inner();

    let server = MockHttpServer::start(MockServerConfig {
        body: zip_bytes,
        support_ranges: true,
        ..Default::default()
    })
    .await;

    let data_dir = tempdir().unwrap();
    let out_dir = tempdir().unwrap();
    let data_arg = data_dir.path().to_str().unwrap();
    let out_arg = out_dir.path().to_str().unwrap();

    // Download WITHOUT --auto-extract so pkg.auto_extract == false.
    let dl_out = Command::new(bin)
        .args([
            "--data-dir",
            data_arg,
            "download",
            &server.url("/plain.zip"),
            "--output-dir",
            out_arg,
        ])
        .output()
        .unwrap();
    assert!(
        dl_out.status.success(),
        "download failed: {}",
        String::from_utf8_lossy(&dl_out.stderr)
    );
    assert!(out_dir.path().join("plain.zip").exists());
    assert!(!out_dir.path().join("plain").join("readme.txt").exists());

    // Explicit `extract 1` without `--password` must still extract cleanly.
    let extract_out = Command::new(bin)
        .args(["--data-dir", data_arg, "extract", "1"])
        .output()
        .unwrap();
    assert!(
        extract_out.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&extract_out.stderr)
    );
    let extract_stdout = String::from_utf8_lossy(&extract_out.stdout);
    assert!(
        extract_stdout.contains("Extracted 1 archive set(s)"),
        "expected extraction summary, got:\n{extract_stdout}"
    );

    let extracted = std::fs::read(out_dir.path().join("plain").join("readme.txt")).unwrap();
    assert_eq!(extracted, plaintext);
    assert!(
        out_dir.path().join("plain.zip").exists(),
        "plain.zip should remain when --delete-archives is not passed"
    );
}

fn cli_command(bin: &str, data_dir: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(["--data-dir", data_dir.to_str().unwrap()]);
    cmd.env_remove("OBSERVERDL_TEST_RESOLVER_PUBKEY");
    cmd.env_remove("OBSERVERDL_TEST_HTTP_REWRITE");
    cmd
}

async fn spawn_router(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

async fn serve_asset(
    State(assets): State<Arc<BTreeMap<String, Vec<u8>>>>,
    axum::extract::Path(path): axum::extract::Path<String>,
) -> Response {
    match assets.get(&path) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn assets_router(assets: BTreeMap<String, Vec<u8>>) -> Router {
    Router::new()
        .route("/{*path}", get(serve_asset))
        .with_state(Arc::new(assets))
}

fn manifest_assets(manifest: &SignedManifest, key: &SigningKey) -> BTreeMap<String, Vec<u8>> {
    let manifest_bytes = manifest.to_json_bytes().unwrap();
    let signature = sign_manifest_bytes(key, &manifest_bytes);
    let mut assets = BTreeMap::new();
    assets.insert("manifest.json".to_string(), manifest_bytes);
    assets.insert(
        "manifest.json.sig".to_string(),
        encode_signature_hex(&signature).into_bytes(),
    );
    assets
}

fn make_ffmpeg_zip(inner_exe: &[u8]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer
            .start_file("ffmpeg-lgpl/bin/ffmpeg.exe", options)
            .unwrap();
        writer.write_all(inner_exe).unwrap();
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn test_cli_resolvers_list_shows_embedded_baseline() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let data_dir = tempdir().unwrap();
    let out = cli_command(bin, data_dir.path())
        .args(["resolvers", "list"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "resolvers list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Resolver bundle: 1.0.0"), "stdout:\n{stdout}");
    for id in [
        "mediafire",
        "gofile",
        "pixeldrain",
        "google_drive",
        "1fichier",
    ] {
        assert!(stdout.contains(id), "missing resolver {id} in:\n{stdout}");
    }
    assert!(stdout.contains("[embedded]"), "stdout:\n{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_resolve_and_download_hoster_via_resolver_with_rewrite() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let payload = b"pixeldrain fixture payload bytes".to_vec();
    let payload_size = payload.len();
    let server_payload = payload.clone();
    let app = Router::new()
        .route(
            "/api/file/good1234/info",
            get(move || async move {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    format!(
                        r#"{{"id":"good1234","name":"report?.pdf","size":{payload_size}}}"#
                    ),
                )
                    .into_response()
            }),
        )
        .route(
            "/api/file/limited/info",
            get(|| async { StatusCode::TOO_MANY_REQUESTS }),
        )
        .route(
            "/api/file/good1234",
            get(move |headers: HeaderMap| {
                let body = server_payload.clone();
                async move {
                    let referer_ok = headers
                        .get(header::REFERER)
                        .and_then(|value| value.to_str().ok())
                        .map(|value| value == "https://pixeldrain.com/")
                        .unwrap_or(false);
                    if !referer_ok {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    (StatusCode::OK, body).into_response()
                }
            }),
        );
    let (base, _handle) = spawn_router(app).await;
    let rewrite = format!("https://pixeldrain.com={base}");
    let data_dir = tempdir().unwrap();
    let out_dir = tempdir().unwrap();

    // resolve prints sanitized items and rewritten direct URL with required headers.
    let resolve_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_HTTP_REWRITE", &rewrite)
        .args(["resolve", "https://pixeldrain.com/u/good1234"])
        .output()
        .unwrap();
    assert!(
        resolve_out.status.success(),
        "resolve failed: {}",
        String::from_utf8_lossy(&resolve_out.stderr)
    );
    let resolve_stdout = String::from_utf8_lossy(&resolve_out.stdout);
    assert!(resolve_stdout.contains("report_.pdf"), "stdout:\n{resolve_stdout}");
    assert!(
        resolve_stdout.contains(&format!("{base}/api/file/good1234?download")),
        "stdout:\n{resolve_stdout}"
    );
    assert!(resolve_stdout.contains("Referer"), "stdout:\n{resolve_stdout}");

    // typed resolver failure must exit non-zero with the failure kind.
    let fail_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_HTTP_REWRITE", &rewrite)
        .args(["resolve", "https://pixeldrain.com/u/limited"])
        .output()
        .unwrap();
    assert!(!fail_out.status.success());
    let fail_stderr = String::from_utf8_lossy(&fail_out.stderr);
    assert!(
        fail_stderr.contains("RateLimited"),
        "stderr:\n{fail_stderr}"
    );

    // download auto-routes the hoster URL through the resolver and sends Referer.
    let dl_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_HTTP_REWRITE", &rewrite)
        .args([
            "download",
            "https://pixeldrain.com/u/good1234",
            "--output-dir",
            out_dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        dl_out.status.success(),
        "download failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&dl_out.stdout),
        String::from_utf8_lossy(&dl_out.stderr)
    );
    let downloaded = std::fs::read(out_dir.path().join("report_.pdf")).unwrap();
    assert_eq!(downloaded, payload);

    let status_out = cli_command(bin, data_dir.path())
        .arg("status")
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_text.contains("report_.pdf"), "status:\n{status_text}");
    assert!(status_text.contains("completed"), "status:\n{status_text}");
    assert!(status_text.contains("http_segmented"), "status:\n{status_text}");
}

const CUSTOM_BUNDLE_SCRIPT: &str = r#"
meta = { id = "custom", version = "2.0.0", domains = { "custom.test" } }
function can_handle(url)
  return string.find(url, "custom.test") ~= nil
end
function resolve(url, ctx)
  return { ok = true, items = { { filename = "demo.bin", url = "https://cdn.custom.test/demo.bin", size = 4 } } }
end
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_resolvers_update_signed_bundle_and_reject_bad_signature() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let key = SigningKey::from_bytes(&[7u8; 32]);
    let pub_hex = verifying_key_hex(&key.verifying_key());
    let manifest = SignedManifest {
        bundle_version: "2.0.0".to_string(),
        scripts: vec![ScriptEntry {
            id: "custom".to_string(),
            path: "custom.lua".to_string(),
            version: Some("2.0.0".to_string()),
            sha256: sha256_hex(CUSTOM_BUNDLE_SCRIPT.as_bytes()),
        }],
        yt_dlp: None,
        ffmpeg_lgpl: None,
    };
    let mut assets = manifest_assets(&manifest, &key);
    assets.insert(
        "resolvers-bundle.tar.gz".to_string(),
        build_bundle_tarball(&[(
            "custom.lua".to_string(),
            CUSTOM_BUNDLE_SCRIPT.as_bytes().to_vec(),
        )])
        .unwrap(),
    );
    let (base, _handle) = spawn_router(assets_router(assets)).await;
    let data_dir = tempdir().unwrap();

    let update_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_RESOLVER_PUBKEY", &pub_hex)
        .args(["resolvers", "update", "--source-url", &base])
        .output()
        .unwrap();
    assert!(
        update_out.status.success(),
        "resolvers update failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&update_out.stdout),
        String::from_utf8_lossy(&update_out.stderr)
    );
    let update_stdout = String::from_utf8_lossy(&update_out.stdout);
    assert!(
        update_stdout.contains("Installed resolver bundle 2.0.0"),
        "stdout:\n{update_stdout}"
    );
    assert!(
        data_dir.path().join("resolvers").join("manifest.json").is_file(),
        "resolvers manifest should be installed"
    );

    let list_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_RESOLVER_PUBKEY", &pub_hex)
        .args(["resolvers", "list"])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(
        list_stdout.contains("Resolver bundle: 2.0.0"),
        "stdout:\n{list_stdout}"
    );
    assert!(
        list_stdout.contains("custom 2.0.0 [updated]"),
        "stdout:\n{list_stdout}"
    );

    let resolve_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_RESOLVER_PUBKEY", &pub_hex)
        .args(["resolve", "https://custom.test/file"])
        .output()
        .unwrap();
    assert!(
        resolve_out.status.success(),
        "resolve via updated bundle failed: {}",
        String::from_utf8_lossy(&resolve_out.stderr)
    );
    let resolve_stdout = String::from_utf8_lossy(&resolve_out.stdout);
    assert!(resolve_stdout.contains("demo.bin"), "stdout:\n{resolve_stdout}");
    assert!(
        resolve_stdout.contains("https://cdn.custom.test/demo.bin"),
        "stdout:\n{resolve_stdout}"
    );

    // Re-running update against the same version reports up-to-date.
    let again_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_RESOLVER_PUBKEY", &pub_hex)
        .args(["resolvers", "update", "--source-url", &base])
        .output()
        .unwrap();
    assert!(again_out.status.success());
    let again_stdout = String::from_utf8_lossy(&again_out.stdout);
    assert!(
        again_stdout.contains("up to date") && again_stdout.contains("2.0.0"),
        "stdout:\n{again_stdout}"
    );

    // A wrong trusted public key must reject the update without writing files.
    let other_key = SigningKey::from_bytes(&[8u8; 32]);
    let other_pub = verifying_key_hex(&other_key.verifying_key());
    let other_data = tempdir().unwrap();
    let bad_out = cli_command(bin, other_data.path())
        .env("OBSERVERDL_TEST_RESOLVER_PUBKEY", &other_pub)
        .args(["resolvers", "update", "--source-url", &base])
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    assert!(!other_data
        .path()
        .join("resolvers")
        .join("manifest.json")
        .exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_tools_status_and_install_verified_from_manifest() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let key = SigningKey::from_bytes(&[7u8; 32]);
    let pub_hex = verifying_key_hex(&key.verifying_key());

    let yt_payload = b"MZ-fake-yt-dlp-cli-payload".to_vec();
    let ff_inner = b"MZ-fake-ffmpeg-cli-payload".to_vec();
    let zip_bytes = make_ffmpeg_zip(&ff_inner);
    let manifest = SignedManifest {
        bundle_version: "1.0.0".to_string(),
        scripts: vec![ScriptEntry {
            id: "demo".to_string(),
            path: "demo.lua".to_string(),
            version: Some("1.0.0".to_string()),
            sha256: sha256_hex(b"-- demo script"),
        }],
        yt_dlp: Some(ToolEntry {
            version: "2026.12.01".to_string(),
            url: format!("{base}/yt-dlp.exe"),
            sha256: sha256_hex(&yt_payload),
            license: "Unlicense".to_string(),
        }),
        ffmpeg_lgpl: Some(ToolEntry {
            version: "7.1-lgpl".to_string(),
            url: format!("{base}/ffmpeg.zip"),
            sha256: sha256_hex(&zip_bytes),
            license: "LGPL-3.0-or-later".to_string(),
        }),
    };
    let mut assets = manifest_assets(&manifest, &key);
    assets.insert("yt-dlp.exe".to_string(), yt_payload.clone());
    assets.insert("ffmpeg.zip".to_string(), zip_bytes);
    let app = assets_router(assets);
    let _handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let data_dir = tempdir().unwrap();
    let status_out = cli_command(bin, data_dir.path())
        .env("PATH", "")
        .args(["tools", "status"])
        .output()
        .unwrap();
    assert!(
        status_out.status.success(),
        "tools status failed: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(
        status_stdout.contains("yt-dlp: not installed"),
        "stdout:\n{status_stdout}"
    );
    assert!(
        status_stdout.contains("ffmpeg: not installed"),
        "stdout:\n{status_stdout}"
    );

    let install_out = cli_command(bin, data_dir.path())
        .env("OBSERVERDL_TEST_RESOLVER_PUBKEY", &pub_hex)
        .args(["tools", "install", "--source-url", &base])
        .output()
        .unwrap();
    assert!(
        install_out.status.success(),
        "tools install failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&install_out.stdout),
        String::from_utf8_lossy(&install_out.stderr)
    );
    let install_stdout = String::from_utf8_lossy(&install_out.stdout);
    assert!(
        install_stdout.contains("Installed yt-dlp 2026.12.01"),
        "stdout:\n{install_stdout}"
    );
    assert!(
        install_stdout.contains("Installed ffmpeg 7.1-lgpl"),
        "stdout:\n{install_stdout}"
    );
    assert!(
        install_stdout.contains("license=LGPL-3.0-or-later"),
        "stdout:\n{install_stdout}"
    );

    let tools_dir = data_dir.path().join("tools");
    assert_eq!(std::fs::read(tools_dir.join("yt-dlp.exe")).unwrap(), yt_payload);
    assert_eq!(std::fs::read(tools_dir.join("ffmpeg.exe")).unwrap(), ff_inner);
    let leftovers: Vec<String> = std::fs::read_dir(&tools_dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "unexpected leftovers: {leftovers:?}");

    let status_after = cli_command(bin, data_dir.path())
        .env("PATH", "")
        .args(["tools", "status"])
        .output()
        .unwrap();
    assert!(status_after.status.success());
    let status_after_stdout = String::from_utf8_lossy(&status_after.stdout);
    assert!(
        status_after_stdout.contains("yt-dlp.exe [tools_dir]"),
        "stdout:\n{status_after_stdout}"
    );
    assert!(
        status_after_stdout.contains("ffmpeg.exe [tools_dir]"),
        "stdout:\n{status_after_stdout}"
    );
}

const FAKE_YTDLP_PS1: &str = r#"
$ErrorActionPreference = "Stop"
$argList = @($args)
if ($argList -contains "--dump-single-json") {
  [Console]::Out.WriteLine('{"title":"Demo Video","ext":"mp4","filesize":1200}')
  exit 0
}
$outIndex = [Array]::IndexOf($argList, "-o")
$template = $argList[$outIndex + 1]
$destDir = Split-Path -Parent $template
[IO.File]::WriteAllText((Join-Path $destDir "ytdlp-args.txt"), ($argList -join "`n"))
[Console]::Out.WriteLine("OBSDL|400|1200|1200|200")
[Console]::Out.Flush()
Start-Sleep -Milliseconds 50
$final = Join-Path $destDir "Demo Video.mp4"
[IO.File]::WriteAllBytes($final, (New-Object byte[] 1200))
[Console]::Out.WriteLine(("OBSDL_FINAL|" + $final))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_download_video_with_ytdlp_path_and_preset() {
    let bin = env!("CARGO_BIN_EXE_observerdl-cli");
    let data_dir = tempdir().unwrap();
    let out_dir = tempdir().unwrap();
    let script_dir = tempdir().unwrap();
    let script_path = script_dir.path().join("fake-ytdlp.ps1");
    std::fs::write(&script_path, FAKE_YTDLP_PS1).unwrap();

    let out = cli_command(bin, data_dir.path())
        .args([
            "download",
            "https://youtu.be/demo123",
            "--ytdlp",
            script_path.to_str().unwrap(),
            "--format",
            "720p",
            "--output-dir",
            out_dir.path().to_str().unwrap(),
            "--connections",
            "2",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "video download failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let final_path = out_dir.path().join("Demo Video.mp4");
    assert!(final_path.is_file(), "missing {final_path:?}");
    assert_eq!(std::fs::metadata(&final_path).unwrap().len(), 1200);

    let args_text = std::fs::read_to_string(out_dir.path().join("ytdlp-args.txt")).unwrap();
    let args: Vec<&str> = args_text.lines().collect();
    assert!(args.contains(&"bestvideo[height<=720]+bestaudio/best[height<=720]"));
    assert!(args.contains(&"--progress-template"));
    assert_eq!(args.last(), Some(&"https://youtu.be/demo123"));

    let status_out = cli_command(bin, data_dir.path())
        .arg("status")
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_text.contains("yt_dlp"), "status:\n{status_text}");
    assert!(status_text.contains("completed"), "status:\n{status_text}");
}
