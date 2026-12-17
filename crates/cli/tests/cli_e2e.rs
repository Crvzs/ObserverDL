use observerdl_core::db::Database;
use observerdl_core::model::{BackendKind, DownloadState, NewDownload, NewPackage};
use observerdl_engine::backend::{TransferBackend, TransferContext, TransferError, TransferRequest};
use observerdl_engine::http::HttpSegmentedBackend;
use observerdl_engine::testserver::{MockHttpServer, MockServerConfig};
use observerdl_engine::throttle::SpeedLimiter;
use sha2::{Digest, Sha256};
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
