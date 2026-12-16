use std::fs;
use std::io::Write;

use observerdl_core::db::Database;
use observerdl_core::model::{BackendKind, DownloadState, NewDownload, NewPackage};
use observerdl_engine::archive::{PackageExtractOutcome, process_completed_package};
use tempfile::tempdir;
use zip::AesMode;
use zip::write::SimpleFileOptions;

#[tokio::test]
async fn test_multipart_package_waits_for_all_volumes_before_extracting() {
    let dir = tempdir().unwrap();
    let dest_dir = dir.path().join("downloads");
    fs::create_dir_all(&dest_dir).unwrap();

    let db = Database::open(&dir.path().join("state.db")).unwrap();
    let pkg_id = db
        .create_package(&NewPackage {
            name: "MultiPart7z".into(),
            dest_dir: dest_dir.clone(),
            auto_extract: true,
        })
        .unwrap();

    // Build a valid 7z archive in memory and split it across two volumes.
    let mut sz_buf = std::io::Cursor::new(Vec::new());
    {
        let mut sz = sevenz_rust2::ArchiveWriter::new(&mut sz_buf).unwrap();
        let data: &[u8] = b"multipart 7z payload verified!";
        sz.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("payload.txt"),
            Some(data),
        )
        .unwrap();
        sz.finish().unwrap();
    }
    let sz_bytes = sz_buf.into_inner();
    let mid = sz_bytes.len() / 2;

    let vol1_path = dest_dir.join("bundle.7z.001");
    let vol2_path = dest_dir.join("bundle.7z.002");
    fs::write(&vol1_path, &sz_bytes[..mid]).unwrap();
    // Write partial/placeholder for vol2 while still downloading.
    fs::write(&vol2_path, b"partial").unwrap();

    let dl1 = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: "https://example.test/bundle.7z.001".into(),
            filename: "bundle.7z.001".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Completed,
            total_bytes: Some(mid as u64),
        })
        .unwrap();
    let dl2 = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: "https://example.test/bundle.7z.002".into(),
            filename: "bundle.7z.002".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Downloading,
            total_bytes: Some((sz_bytes.len() - mid) as u64),
        })
        .unwrap();

    // While vol2 is still Downloading, post-processor must wait without touching disk.
    let outcome1 = process_completed_package(&db, pkg_id, false, None)
        .await
        .unwrap();
    assert!(
        matches!(
            outcome1,
            PackageExtractOutcome::WaitingForIncompleteDownloads { remaining: 1 }
        ),
        "expected WaitingForIncompleteDownloads {{ remaining: 1 }}, got {outcome1:?}"
    );
    assert!(!dest_dir.join("bundle").exists());
    assert_eq!(
        db.get_download(dl1).unwrap().unwrap().state,
        DownloadState::Completed
    );
    assert_eq!(
        db.get_download(dl2).unwrap().unwrap().state,
        DownloadState::Downloading
    );

    // Complete vol2 and mark it Completed in SQLite.
    fs::write(&vol2_path, &sz_bytes[mid..]).unwrap();
    db.update_download_state(dl2, DownloadState::Completed, None)
        .unwrap();

    let outcome2 = process_completed_package(&db, pkg_id, false, None)
        .await
        .unwrap();
    match outcome2 {
        PackageExtractOutcome::Extracted(results) => {
            assert_eq!(results.len(), 1);
            assert_eq!(
                fs::read(results[0].output_dir.join("payload.txt")).unwrap(),
                b"multipart 7z payload verified!"
            );
        }
        other => panic!("expected Extracted, got {other:?}"),
    }

    assert_eq!(
        db.get_download(dl1).unwrap().unwrap().state,
        DownloadState::Completed
    );
    assert_eq!(
        db.get_download(dl2).unwrap().unwrap().state,
        DownloadState::Completed
    );
}

#[tokio::test]
async fn test_encrypted_package_transitions_to_password_needed_and_retries_cleanly() {
    let dir = tempdir().unwrap();
    let dest_dir = dir.path().join("downloads");
    fs::create_dir_all(&dest_dir).unwrap();

    let db = Database::open(&dir.path().join("state.db")).unwrap();
    let pkg_id = db
        .create_package(&NewPackage {
            name: "EncryptedZip".into(),
            dest_dir: dest_dir.clone(),
            auto_extract: true,
        })
        .unwrap();

    let zip_path = dest_dir.join("vault.zip");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, "secret123");
        zw.start_file("secret.txt", opts).unwrap();
        zw.write_all(b"classified payload").unwrap();
        zw.finish().unwrap();
    }

    let dl_id = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: "https://example.test/vault.zip".into(),
            filename: "vault.zip".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Completed,
            total_bytes: None,
        })
        .unwrap();

    // 1. First attempt without password -> PasswordNeeded (wrong_password: false), archive preserved.
    let res1 = process_completed_package(&db, pkg_id, true, None)
        .await
        .unwrap();
    match res1 {
        PackageExtractOutcome::PasswordNeeded {
            archive_name,
            wrong_password,
        } => {
            assert_eq!(archive_name, "vault.zip");
            assert!(!wrong_password);
        }
        other => panic!("expected PasswordNeeded, got {other:?}"),
    }
    let row1 = db.get_download(dl_id).unwrap().unwrap();
    assert_eq!(row1.state, DownloadState::PasswordNeeded);
    assert!(row1.error.is_some());
    assert!(zip_path.exists(), "zip must NOT be deleted when password is missing");

    // 2. Retry with wrong password -> PasswordNeeded (wrong_password: true), archive preserved.
    let res2 = process_completed_package(&db, pkg_id, true, Some("bad"))
        .await
        .unwrap();
    match res2 {
        PackageExtractOutcome::PasswordNeeded {
            archive_name,
            wrong_password,
        } => {
            assert_eq!(archive_name, "vault.zip");
            assert!(wrong_password);
        }
        other => panic!("expected PasswordNeeded with wrong_password=true, got {other:?}"),
    }
    let row2 = db.get_download(dl_id).unwrap().unwrap();
    assert_eq!(row2.state, DownloadState::PasswordNeeded);
    assert!(row2.error.is_some());
    assert!(zip_path.exists(), "zip must NOT be deleted on wrong password");

    // 3. Retry with correct password -> Completed, payload extracted, archive deleted.
    let res3 = process_completed_package(&db, pkg_id, true, Some("secret123"))
        .await
        .unwrap();
    match res3 {
        PackageExtractOutcome::Extracted(results) => {
            assert_eq!(results.len(), 1);
            assert_eq!(
                fs::read(results[0].output_dir.join("secret.txt")).unwrap(),
                b"classified payload"
            );
            assert_eq!(results[0].deleted_volumes, vec![zip_path.clone()]);
        }
        other => panic!("expected Extracted, got {other:?}"),
    }
    let row3 = db.get_download(dl_id).unwrap().unwrap();
    assert_eq!(row3.state, DownloadState::Completed);
    assert!(row3.error.is_none());
    assert!(!zip_path.exists(), "zip should be deleted after successful extraction");
}

#[tokio::test]
async fn test_auto_extract_disabled_skips_archives() {
    let dir = tempdir().unwrap();
    let dest_dir = dir.path().join("downloads");
    fs::create_dir_all(&dest_dir).unwrap();

    let db = Database::open(&dir.path().join("state.db")).unwrap();
    let pkg_id = db
        .create_package(&NewPackage {
            name: "NoExtract".into(),
            dest_dir: dest_dir.clone(),
            auto_extract: false,
        })
        .unwrap();

    let zip_path = dest_dir.join("archive.zip");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        zw.start_file("hello.txt", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"hi").unwrap();
        zw.finish().unwrap();
    }

    let dl_id = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: "https://example.test/archive.zip".into(),
            filename: "archive.zip".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Completed,
            total_bytes: None,
        })
        .unwrap();

    let outcome = process_completed_package(&db, pkg_id, true, None)
        .await
        .unwrap();
    assert!(
        matches!(outcome, PackageExtractOutcome::SkippedNotEnabled),
        "expected SkippedNotEnabled, got {outcome:?}"
    );
    assert!(zip_path.exists(), "archive must remain untouched when auto_extract is false");
    assert!(!dest_dir.join("archive").exists());
    assert_eq!(
        db.get_download(dl_id).unwrap().unwrap().state,
        DownloadState::Completed
    );
}

#[tokio::test]
async fn test_incomplete_volumes_no_archives_and_traversal_failure_states() {
    let dir = tempdir().unwrap();
    let dest_dir = dir.path().join("downloads");
    fs::create_dir_all(&dest_dir).unwrap();
    let db = Database::open(&dir.path().join("state.db")).unwrap();

    // 1. NoArchivesFound for non-archive file.
    let pkg_media = db
        .create_package(&NewPackage {
            name: "Media".into(),
            dest_dir: dest_dir.clone(),
            auto_extract: true,
        })
        .unwrap();
    let media_path = dest_dir.join("clip.mp4");
    fs::write(&media_path, b"not an archive").unwrap();
    db.add_download(&NewDownload {
        package_id: pkg_media,
        url: "https://example.test/clip.mp4".into(),
        filename: "clip.mp4".into(),
        backend: BackendKind::HttpSegmented,
        state: DownloadState::Completed,
        total_bytes: None,
    })
    .unwrap();
    let media_out = process_completed_package(&db, pkg_media, true, None)
        .await
        .unwrap();
    assert!(matches!(media_out, PackageExtractOutcome::NoArchivesFound));
    assert!(media_path.exists());

    // 2. IncompleteVolumes when part 2 is missing.
    let pkg_inc = db
        .create_package(&NewPackage {
            name: "Incomplete".into(),
            dest_dir: dest_dir.clone(),
            auto_extract: true,
        })
        .unwrap();
    let p1 = dest_dir.join("broken.7z.001");
    let p3 = dest_dir.join("broken.7z.003");
    fs::write(&p1, b"part1").unwrap();
    fs::write(&p3, b"part3").unwrap();
    db.add_download(&NewDownload {
        package_id: pkg_inc,
        url: "https://example.test/broken.7z.001".into(),
        filename: "broken.7z.001".into(),
        backend: BackendKind::HttpSegmented,
        state: DownloadState::Completed,
        total_bytes: None,
    })
    .unwrap();
    db.add_download(&NewDownload {
        package_id: pkg_inc,
        url: "https://example.test/broken.7z.003".into(),
        filename: "broken.7z.003".into(),
        backend: BackendKind::HttpSegmented,
        state: DownloadState::Completed,
        total_bytes: None,
    })
    .unwrap();
    let inc_out = process_completed_package(&db, pkg_inc, true, None)
        .await
        .unwrap();
    match inc_out {
        PackageExtractOutcome::IncompleteVolumes(missing) => {
            assert_eq!(missing, vec!["broken.7z.002".to_string()]);
        }
        other => panic!("expected IncompleteVolumes, got {other:?}"),
    }
    assert!(p1.exists() && p3.exists());

    // 3. PathTraversal transitions download row to Failed and never deletes source archive.
    let pkg_evil = db
        .create_package(&NewPackage {
            name: "Evil".into(),
            dest_dir: dest_dir.clone(),
            auto_extract: true,
        })
        .unwrap();
    let evil_zip = dest_dir.join("evil.zip");
    {
        let f = fs::File::create(&evil_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        zw.start_file("../../escape.txt", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"pwned").unwrap();
        zw.finish().unwrap();
    }
    let dl_evil = db
        .add_download(&NewDownload {
            package_id: pkg_evil,
            url: "https://example.test/evil.zip".into(),
            filename: "evil.zip".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Completed,
            total_bytes: None,
        })
        .unwrap();
    let evil_err = process_completed_package(&db, pkg_evil, true, None)
        .await
        .unwrap_err();
    assert!(
        evil_err.to_string().contains("escape.txt")
            || evil_err.to_string().contains("unsafe path"),
        "unexpected error: {evil_err}"
    );
    let evil_row = db.get_download(dl_evil).unwrap().unwrap();
    assert_eq!(evil_row.state, DownloadState::Failed);
    assert!(evil_row.error.is_some());
    assert!(evil_zip.exists(), "evil.zip must NOT be deleted on failure");
}
