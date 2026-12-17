use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use observerdl_core::db::Database;
use observerdl_core::model::{
    BackendKind, DownloadState, NewDownload, NewPackage,
};
use observerdl_engine::backend::{
    TransferBackend, TransferContext, TransferError, TransferEvent, TransferRequest,
};
use observerdl_engine::throttle::SpeedLimiter;
use observerdl_resolvers::{is_video_url, YtDlpBackend, YtDlpPreset};
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn powershell_prefix(script: &std::path::Path) -> Vec<String> {
    vec![
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-File".to_string(),
        script.to_string_lossy().into_owned(),
    ]
}

const SUCCESS_SCRIPT: &str = r#"
$ErrorActionPreference = "Stop"
$argList = @($args)
if ($argList -contains "--dump-single-json") {
  [Console]::Out.WriteLine('{"title":"Demo Clip","ext":"mp4","filesize":1200}')
  exit 0
}
$outIndex = [Array]::IndexOf($argList, "-o")
$template = $argList[$outIndex + 1]
$destDir = Split-Path -Parent $template
[IO.File]::WriteAllText((Join-Path $destDir "args.txt"), ($argList -join "`n"))
[Console]::Out.WriteLine("OBSDL|300|1200|1200|150")
[Console]::Out.Flush()
Start-Sleep -Milliseconds 100
[Console]::Out.WriteLine("OBSDL|900|NA|1200|450")
[Console]::Out.Flush()
Start-Sleep -Milliseconds 50
$final = Join-Path $destDir "Demo Clip [abc].mp4"
[IO.File]::WriteAllBytes($final, (New-Object byte[] 1200))
[Console]::Out.WriteLine(("OBSDL_FINAL|" + $final))
"#;

const CANCEL_SCRIPT: &str = r#"
$argList = @($args)
if ($argList -contains "--dump-single-json") {
  [Console]::Out.WriteLine('{"title":"Long Clip","ext":"mp4","filesize":5000}')
  exit 0
}
[Console]::Out.WriteLine("OBSDL|100|5000|5000|100")
[Console]::Out.Flush()
Start-Sleep -Seconds 30
"#;

const PROBE_FAIL_SCRIPT: &str = r#"
[Console]::Error.WriteLine("ERROR: Unsupported URL: https://example.com/nope")
exit 1
"#;

const DOWNLOAD_FAIL_SCRIPT: &str = r#"
$argList = @($args)
if ($argList -contains "--dump-single-json") {
  [Console]::Out.WriteLine('{"title":"Bad Video","ext":"mp4"}')
  exit 0
}
[Console]::Error.WriteLine("ERROR: Video unavailable")
exit 2
"#;

fn test_backend(dir: &std::path::Path, script_body: &str, preset: YtDlpPreset) -> YtDlpBackend {
    let script_path = dir.join("fake-ytdlp.ps1");
    std::fs::write(&script_path, script_body).unwrap();
    YtDlpBackend::with_command_prefix(
        "powershell.exe",
        powershell_prefix(&script_path),
        preset,
    )
}

fn setup_db() -> (tempfile::TempDir, Arc<Database>, observerdl_core::model::DownloadId, PathBuf) {
    let dir = tempdir().unwrap();
    let dest = dir.path().join("downloads");
    let db = Arc::new(Database::open(&dir.path().join("state.db")).unwrap());
    let pkg = db
        .create_package(&NewPackage {
            name: "media".to_string(),
            dest_dir: dest.clone(),
            auto_extract: false,
        })
        .unwrap();
    let dl = db
        .add_download(&NewDownload {
            package_id: pkg,
            url: "https://youtu.be/abc123".to_string(),
            filename: "pending".to_string(),
            backend: BackendKind::YtDlp,
            state: DownloadState::Queued,
            total_bytes: None,
        })
        .unwrap();
    (dir, db, dl, dest)
}

#[test]
fn test_can_handle_known_video_hosts_only() {
    assert!(is_video_url("https://www.youtube.com/watch?v=abc"));
    assert!(is_video_url("https://youtu.be/abc123"));
    assert!(is_video_url("https://vimeo.com/12345"));
    assert!(is_video_url("https://clips.twitch.tv/xyz"));
    assert!(is_video_url("https://www.reddit.com/r/videos/comments/x/y"));
    assert!(!is_video_url("https://pixeldrain.com/u/abc"));
    assert!(!is_video_url("https://example.com/video.mp4"));
    assert!(!is_video_url("not a url"));

    let backend = YtDlpBackend::new("yt-dlp.exe");
    assert_eq!(backend.kind(), BackendKind::YtDlp);
    assert!(backend.can_handle("https://youtu.be/abc123"));
    assert!(!backend.can_handle("https://mediafire.com/file/x/y/file"));
}

#[test]
fn test_preset_parsing_and_names() {
    assert_eq!(YtDlpPreset::parse("best"), Some(YtDlpPreset::Best));
    assert_eq!(YtDlpPreset::parse("1080p"), Some(YtDlpPreset::P1080));
    assert_eq!(YtDlpPreset::parse("720"), Some(YtDlpPreset::P720));
    assert_eq!(YtDlpPreset::parse("Audio"), Some(YtDlpPreset::Audio));
    assert_eq!(YtDlpPreset::parse("weird"), None);
    assert_eq!(YtDlpPreset::Audio.as_str(), "audio");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_probe_progress_checkpoints_and_completion() {
    let script_dir = tempdir().unwrap();
    let ffmpeg_dir = tempdir().unwrap();
    let backend = test_backend(script_dir.path(), SUCCESS_SCRIPT, YtDlpPreset::P720)
        .with_ffmpeg_location(Some(ffmpeg_dir.path().to_path_buf()));

    let (_guard, db, dl, dest) = setup_db();
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let dest_dir = dest.clone();
    let db_for_ctx = db.clone();
    let ctx = TransferContext::new(
        db_for_ctx,
        SpeedLimiter::new(None),
        cancel,
        tx,
    );
    let req = TransferRequest {
        id: dl,
        url: "https://youtu.be/abc123".to_string(),
        dest_dir: dest_dir.clone(),
        filename: None,
        max_connections: 4,
        min_split_bytes: 1024,
        ephemeral_headers: None,
    };

    let final_path = backend.run(req, ctx).await.unwrap();
    assert_eq!(final_path, dest_dir.join("Demo Clip [abc].mp4"));
    assert_eq!(std::fs::metadata(&final_path).unwrap().len(), 1200);

    // Collect lifecycle events.
    let mut probed = None;
    let mut progresses = Vec::new();
    let mut completed = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            TransferEvent::Probed {
                filename,
                total_bytes,
                etag,
                last_modified,
                supports_ranges,
            } => {
                probed = Some((filename, total_bytes, etag, last_modified, supports_ranges));
            }
            TransferEvent::Progress {
                downloaded_bytes,
                total_bytes,
                bytes_per_sec,
                segments,
            } => {
                assert_eq!(segments.len(), 1);
                progresses.push((downloaded_bytes, total_bytes, bytes_per_sec));
            }
            TransferEvent::Completed {
                final_path,
                total_bytes,
            } => completed = Some((final_path, total_bytes)),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    assert_eq!(
        probed,
        Some((
            "Demo Clip.mp4".to_string(),
            Some(1200),
            None,
            None,
            false
        ))
    );
    assert_eq!(
        progresses,
        vec![
            (300, Some(1200), 150),
            (900, Some(1200), 450)
        ]
    );
    assert_eq!(completed, Some((final_path.clone(), 1200)));

    // Verify DB checkpoints and final state.
    let record = db.get_download(dl).unwrap().unwrap();
    assert_eq!(record.state, DownloadState::Completed);
    assert_eq!(record.downloaded_bytes, 1200);
    assert_eq!(record.total_bytes, Some(1200));
    assert_eq!(record.filename, "Demo Clip [abc].mp4");
    let segments = db.load_segments(dl).unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].start_byte, 0);
    assert_eq!(segments[0].end_byte, 1199);
    assert_eq!(segments[0].downloaded_bytes, 1200);
    assert!(segments[0].done);

    // Verify args passed to the (fake) yt-dlp process.
    let args_text = std::fs::read_to_string(dest_dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args_text.lines().collect();
    assert!(!args.contains(&"--dump-single-json")); // download invocation only
    assert!(args.contains(&"--newline"));
    assert!(args.contains(&"--progress-template"));
    assert!(args.contains(&"download:OBSDL|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s"));
    assert!(args.contains(&"--print"));
    assert!(args.contains(&"after_move:OBSDL_FINAL|%(filepath)s"));
    assert!(args.contains(&"-f"));
    assert!(args.contains(&"bestvideo[height<=720]+bestaudio/best[height<=720]"));
    assert!(args.contains(&"--ffmpeg-location"));
    assert!(args.contains(&ffmpeg_dir.path().to_string_lossy().as_ref()));
    assert_eq!(args.last(), Some(&"https://youtu.be/abc123"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_cancellation_kills_process_and_marks_paused() {
    let script_dir = tempdir().unwrap();
    let backend = test_backend(script_dir.path(), CANCEL_SCRIPT, YtDlpPreset::Best);

    let (_guard, db, dl, dest) = setup_db();
    let cancel = CancellationToken::new();
    let cancel_handle = cancel.clone();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx);
    let req = TransferRequest {
        id: dl,
        url: "https://youtu.be/long".to_string(),
        dest_dir: dest,
        filename: Some("long.mp4".to_string()),
        max_connections: 4,
        min_split_bytes: 1024,
        ephemeral_headers: None,
    };

    let handle = tokio::spawn(async move { backend.run(req, ctx).await });

    // Wait for the first progress event, then cancel.
    let first = tokio::time::timeout(Duration::from_secs(15), rx.recv())
        .await
        .expect("timed out waiting for events")
        .expect("event channel closed");
    assert!(matches!(
        first,
        TransferEvent::Probed { .. } | TransferEvent::Progress { .. }
    ));
    // Drain until we see a Progress event.
    let mut saw_progress = matches!(first, TransferEvent::Progress { .. });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !saw_progress {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for progress")
            .expect("event channel closed");
        if matches!(event, TransferEvent::Progress { .. }) {
            saw_progress = true;
        }
    }
    cancel_handle.cancel();

    let result = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("backend did not stop promptly after cancellation")
        .unwrap();
    assert!(matches!(result, Err(TransferError::Cancelled)), "{result:?}");

    let mut saw_paused = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, TransferEvent::Paused) {
            saw_paused = true;
        }
    }
    assert!(saw_paused, "expected Paused event");
    let record = db.get_download(dl).unwrap().unwrap();
    assert_eq!(record.state, DownloadState::Paused);
    assert_eq!(record.error, None);
    assert_eq!(record.downloaded_bytes, 100);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_probe_failure_marks_failed() {
    let script_dir = tempdir().unwrap();
    let backend = test_backend(script_dir.path(), PROBE_FAIL_SCRIPT, YtDlpPreset::Best);
    let (_guard, db, dl, dest) = setup_db();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx);
    let req = TransferRequest {
        id: dl,
        url: "https://youtu.be/nope".to_string(),
        dest_dir: dest,
        filename: None,
        max_connections: 4,
        min_split_bytes: 1024,
        ephemeral_headers: None,
    };

    let result = backend.run(req, ctx).await;
    match result {
        Err(TransferError::Network(message)) => {
            assert!(message.contains("Unsupported URL"), "message: {message}");
        }
        other => panic!("expected network failure, got {other:?}"),
    }
    let mut saw_failed = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, TransferEvent::Failed(TransferError::Network(_))) {
            saw_failed = true;
        }
    }
    assert!(saw_failed, "expected Failed event");
    let record = db.get_download(dl).unwrap().unwrap();
    assert_eq!(record.state, DownloadState::Failed);
    assert!(record.error.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_download_failure_marks_failed() {
    let script_dir = tempdir().unwrap();
    let backend = test_backend(script_dir.path(), DOWNLOAD_FAIL_SCRIPT, YtDlpPreset::Audio);
    let (_guard, db, dl, dest) = setup_db();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = TransferContext::new(db.clone(), SpeedLimiter::new(None), CancellationToken::new(), tx);
    let req = TransferRequest {
        id: dl,
        url: "https://youtu.be/bad".to_string(),
        dest_dir: dest.clone(),
        filename: None,
        max_connections: 4,
        min_split_bytes: 1024,
        ephemeral_headers: None,
    };

    let result = backend.run(req, ctx).await;
    match result {
        Err(TransferError::Network(message)) => {
            assert!(message.contains("Video unavailable"), "message: {message}");
        }
        other => panic!("expected network failure, got {other:?}"),
    }
    let mut saw_failed = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, TransferEvent::Failed(_)) {
            saw_failed = true;
        }
    }
    assert!(saw_failed);
    let record = db.get_download(dl).unwrap().unwrap();
    assert_eq!(record.state, DownloadState::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_rejects_option_injection_and_non_http_urls() {
    let backend = YtDlpBackend::new("nonexistent-yt-dlp-binary.exe");
    for bad_url in [
        "--exec calc.exe",
        "-v",
        "file:///C:/Windows/win.ini",
        "ftp://example.com/video.mp4",
        "",
    ] {
        let err = backend.probe_formats(bad_url).await.unwrap_err();
        assert!(
            matches!(err, TransferError::Network(_)),
            "url {bad_url:?}: expected validation error before launch, got {err:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_probe_formats_returns_metadata_and_presets() {
    const FORMATS_SCRIPT: &str = r#"
[Console]::Out.WriteLine('{"title":"4K Sample","ext":"mp4","filesize":50000,"duration":125.4,"formats":[{"height":720,"vcodec":"avc1","acodec":"none"},{"height":1080,"vcodec":"avc1","acodec":"none"},{"vcodec":"none","acodec":"opus"}]}')
exit 0
"#;
    let script_dir = tempdir().unwrap();
    let backend = test_backend(script_dir.path(), FORMATS_SCRIPT, YtDlpPreset::Best);
    let probe = backend
        .probe_formats("https://youtu.be/abc123")
        .await
        .unwrap();
    assert_eq!(probe.title.as_deref(), Some("4K Sample"));
    assert_eq!(probe.ext.as_deref(), Some("mp4"));
    assert_eq!(probe.total_bytes, Some(50000));
    assert_eq!(probe.duration_secs, Some(125));
    assert_eq!(
        probe.available_presets,
        vec![
            YtDlpPreset::Best,
            YtDlpPreset::P1080,
            YtDlpPreset::P720,
            YtDlpPreset::Audio,
        ]
    );

    // Video capped at 720p should omit 1080p preset.
    const HD720_SCRIPT: &str = r#"
[Console]::Out.WriteLine('{"title":"720p Clip","ext":"webm","formats":[{"height":720,"vcodec":"vp9","acodec":"opus"}]}')
exit 0
"#;
    let script_dir2 = tempdir().unwrap();
    let backend2 = test_backend(script_dir2.path(), HD720_SCRIPT, YtDlpPreset::Best);
    let probe2 = backend2
        .probe_formats("https://youtu.be/hd720")
        .await
        .unwrap();
    assert_eq!(
        probe2.available_presets,
        vec![YtDlpPreset::Best, YtDlpPreset::P720, YtDlpPreset::Audio]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ytdlp_cancel_during_slow_probe_kills_child() {
    const SLOW_PROBE_SCRIPT: &str = r#"
Start-Sleep -Seconds 30
"#;
    let script_dir = tempdir().unwrap();
    let backend = test_backend(script_dir.path(), SLOW_PROBE_SCRIPT, YtDlpPreset::Best);
    let (_guard, db, dl, dest) = setup_db();
    let cancel = CancellationToken::new();
    let cancel_handle = cancel.clone();
    let (tx, _rx) = mpsc::unbounded_channel();
    let ctx = TransferContext::new(db.clone(), SpeedLimiter::new(None), cancel, tx);
    let req = TransferRequest {
        id: dl,
        url: "https://youtu.be/slowprobe".to_string(),
        dest_dir: dest,
        filename: None,
        max_connections: 4,
        min_split_bytes: 1024,
        ephemeral_headers: None,
    };

    let handle = tokio::spawn(async move { backend.run(req, ctx).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    cancel_handle.cancel();

    let result = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("slow probe did not cancel promptly")
        .unwrap();
    assert!(matches!(result, Err(TransferError::Cancelled)), "{result:?}");
    let record = db.get_download(dl).unwrap().unwrap();
    assert_eq!(record.state, DownloadState::Paused);
}
