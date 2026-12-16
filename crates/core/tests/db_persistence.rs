use observerdl_core::db::Database;
use observerdl_core::model::{
    BackendKind, DownloadState, EphemeralRequestHeaders, NewDownload, NewPackage, SegmentState,
};
use tempfile::tempdir;

#[test]
fn test_wal_mode_package_download_and_segment_checkpoints() {
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("state.db")).unwrap();

    let pkg_id = db
        .create_package(&NewPackage {
            name: "Album".into(),
            dest_dir: dir.path().to_path_buf(),
            auto_extract: true,
        })
        .unwrap();

    let dl_id = db
        .add_download(&NewDownload {
            package_id: pkg_id,
            url: "https://example.test/file.bin".into(),
            filename: "file.bin".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: Some(10_000_000),
        })
        .unwrap();

    db.update_download_metadata(dl_id, Some(10_000_000), Some("\"etag-1\""), None, None)
        .unwrap();
    let segs = vec![
        SegmentState {
            index: 0,
            start_byte: 0,
            end_byte: 4_999_999,
            downloaded_bytes: 2_500_000,
            done: false,
        },
        SegmentState {
            index: 1,
            start_byte: 5_000_000,
            end_byte: 9_999_999,
            downloaded_bytes: 5_000_000,
            done: true,
        },
    ];
    db.save_segments(dl_id, &segs, 7_500_000).unwrap();

    let rec = db.get_download(dl_id).unwrap().unwrap();
    assert_eq!(rec.etag.as_deref(), Some("\"etag-1\""));
    assert_eq!(rec.downloaded_bytes, 7_500_000);
    assert_eq!(db.load_segments(dl_id).unwrap(), segs);
}

#[test]
fn test_crash_recovery_resets_downloading_to_paused() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("state.db");
    let dl_id = {
        let db = Database::open(&db_path).unwrap();
        let pkg = db
            .create_package(&NewPackage {
                name: "Interrupted".into(),
                dest_dir: dir.path().to_path_buf(),
                auto_extract: false,
            })
            .unwrap();
        db.add_download(&NewDownload {
            package_id: pkg,
            url: "https://example.test/big.iso".into(),
            filename: "big.iso".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Downloading,
            total_bytes: Some(100),
        })
        .unwrap()
    };

    let db = Database::open(&db_path).unwrap();
    let recovered = db.recover_interrupted_downloads().unwrap();
    assert_eq!(recovered, 1);
    assert_eq!(
        db.get_download(dl_id).unwrap().unwrap().state,
        DownloadState::Paused
    );
}

#[test]
fn test_ephemeral_headers_redact_cookie_in_debug() {
    let headers = EphemeralRequestHeaders {
        referer: Some("https://portal.example/".into()),
        user_agent: Some("Mozilla/5.0".into()),
        cookie: Some("session=super-secret-token".into()),
    };
    let dbg = format!("{headers:?}");
    assert!(!dbg.contains("super-secret-token"));
    assert!(dbg.contains("<redacted>"));
}
