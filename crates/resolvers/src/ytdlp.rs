//! `TransferBackend` implementation driving an external `yt-dlp` executable.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use observerdl_core::model::{BackendKind, DownloadState, SegmentState};
use observerdl_core::sanitize::sanitize_filename;
use observerdl_engine::backend::{
    TransferBackend, TransferContext, TransferError, TransferEvent, TransferRequest,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use url::Url;

const PROGRESS_PREFIX: &str = "OBSDL|";
const FINAL_PREFIX: &str = "OBSDL_FINAL|";
const PROGRESS_TEMPLATE: &str =
    "download:OBSDL|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s";
const FINAL_PRINT_TEMPLATE: &str = "after_move:OBSDL_FINAL|%(filepath)s";
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// Quality/format presets exposed by the video download flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum YtDlpPreset {
    /// Best available video + audio.
    Best,
    /// Best video up to 1080p + best audio.
    P1080,
    /// Best video up to 720p + best audio.
    P720,
    /// Audio-only extraction (MP3 via ffmpeg).
    Audio,
}

impl YtDlpPreset {
    /// Parses a CLI preset name (`best`, `1080p`, `720p`, `audio`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "best" => Some(Self::Best),
            "1080p" | "1080" => Some(Self::P1080),
            "720p" | "720" => Some(Self::P720),
            "audio" | "mp3" => Some(Self::Audio),
            _ => None,
        }
    }

    /// Stable lowercase CLI name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::Audio => "audio",
        }
    }

    fn format_args(&self) -> &'static [&'static str] {
        match self {
            Self::Best => &["-f", "bestvideo+bestaudio/best"],
            Self::P1080 => &["-f", "bestvideo[height<=1080]+bestaudio/best[height<=1080]"],
            Self::P720 => &["-f", "bestvideo[height<=720]+bestaudio/best[height<=720]"],
            Self::Audio => &["-f", "bestaudio/best", "-x", "--audio-format", "mp3"],
        }
    }
}

/// Known video/audio hosting domains auto-routed to [`YtDlpBackend`].
const VIDEO_DOMAINS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "youtube-nocookie.com",
    "vimeo.com",
    "twitch.tv",
    "twitter.com",
    "x.com",
    "tiktok.com",
    "reddit.com",
    "soundcloud.com",
    "bilibili.com",
    "dailymotion.com",
    "facebook.com",
    "instagram.com",
    "vimeo.com",
    "streamable.com",
];

/// Returns `true` when the URL host is a recognized video/audio platform.
pub fn is_video_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    VIDEO_DOMAINS
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

/// External `yt-dlp` transfer backend with format probing, progress checkpoints, and cancellation.
#[derive(Debug, Clone)]
pub struct YtDlpBackend {
    executable: PathBuf,
    presets: Vec<String>,
    preset: YtDlpPreset,
    ffmpeg_location: Option<PathBuf>,
}

impl YtDlpBackend {
    /// Creates a backend using the `best` preset.
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self::with_preset(executable, YtDlpPreset::Best)
    }

    /// Creates a backend with a specific quality/format preset.
    pub fn with_preset(executable: impl Into<PathBuf>, preset: YtDlpPreset) -> Self {
        Self {
            executable: executable.into(),
            presets: Vec::new(),
            preset,
            ffmpeg_location: None,
        }
    }

    /// Creates a backend that runs a command prefix before yt-dlp arguments.
    ///
    /// Used by tests to run a local mock script instead of a real `yt-dlp.exe`.
    pub fn with_command_prefix(
        executable: impl Into<PathBuf>,
        prefix_args: Vec<String>,
        preset: YtDlpPreset,
    ) -> Self {
        Self {
            executable: executable.into(),
            presets: prefix_args,
            preset,
            ffmpeg_location: None,
        }
    }

    /// Sets an optional directory containing `ffmpeg` for yt-dlp merging/extraction.
    pub fn with_ffmpeg_location(mut self, dir: Option<PathBuf>) -> Self {
        self.ffmpeg_location = dir;
        self
    }

    /// Configured preset.
    pub fn preset(&self) -> YtDlpPreset {
        self.preset
    }

    fn base_command(&self) -> Command {
        let mut cmd = Command::new(&self.executable);
        cmd.args(&self.presets);
        cmd.stdin(Stdio::null());
        cmd.kill_on_drop(true);
        cmd
    }

    async fn probe(&self, url: &str) -> Result<ProbeInfo, TransferError> {
        let mut cmd = self.base_command();
        cmd.arg("--dump-single-json")
            .arg("--skip-download")
            .arg("--no-warnings")
            .arg("--no-playlist")
            .arg("--ignore-config")
            .arg(url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let output = tokio::time::timeout(PROBE_TIMEOUT, cmd.output())
            .await
            .map_err(|_| TransferError::Network("yt-dlp probe timed out".to_string()))?
            .map_err(|err| TransferError::Network(format!("failed to launch yt-dlp: {err}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            let detail = if detail.is_empty() {
                format!("exit status {}", output.status)
            } else {
                detail.lines().last().unwrap_or(detail).to_string()
            };
            return Err(TransferError::Network(format!(
                "yt-dlp probe failed: {detail}"
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_probe_json(&stdout)
    }

    async fn run_inner(
        &self,
        req: &TransferRequest,
        ctx: &TransferContext,
    ) -> Result<PathBuf, TransferError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }

        std::fs::create_dir_all(&req.dest_dir).map_err(|err| {
            TransferError::Io(format!(
                "failed to create destination directory {}: {err}",
                req.dest_dir.display()
            ))
        })?;

        let probe = self.probe(&req.url).await?;
        let probed_filename = derive_probed_filename(req.filename.as_deref(), &probe);
        let total_bytes = probe.total_bytes;
        let _ = ctx.db.update_download_metadata(
            req.id,
            total_bytes,
            None,
            None,
            Some(&probed_filename),
        );
        let _ = ctx.events.send(TransferEvent::Probed {
            filename: probed_filename.clone(),
            total_bytes,
            etag: None,
            last_modified: None,
            supports_ranges: false,
        });
        ctx.db
            .update_download_state(req.id, DownloadState::Downloading, None)
            .map_err(|err| {
                TransferError::Io(format!("failed to update download state: {err}"))
            })?;

        let output_template = output_template(&req.dest_dir, req.filename.as_deref());
        let mut cmd = self.base_command();
        cmd.arg("--newline")
            .arg("--no-warnings")
            .arg("--ignore-config")
            .arg("--no-playlist")
            .arg("--progress-template")
            .arg(PROGRESS_TEMPLATE)
            .arg("--print")
            .arg(FINAL_PRINT_TEMPLATE)
            .arg("-o")
            .arg(&output_template);
        if let Some(dir) = &self.ffmpeg_location {
            cmd.arg("--ffmpeg-location").arg(dir);
        }
        for arg in self.preset.format_args() {
            cmd.arg(arg);
        }
        cmd.arg(&req.url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|err| TransferError::Network(format!("failed to launch yt-dlp: {err}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| TransferError::Network("yt-dlp stdout was not piped".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| TransferError::Network("yt-dlp stderr was not piped".to_string()))?;

        let stderr_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut collected = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if collected.len() < 16 * 1024 {
                            collected.push_str(&line);
                        }
                    }
                }
            }
            collected
        });

        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut final_path: Option<PathBuf> = None;
        let mut last_downloaded: u64 = 0;
        let mut last_total: Option<u64> = total_bytes;
        let mut last_segments: Vec<SegmentState> = Vec::new();

        loop {
            line.clear();
            let next = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    let _ = stderr_task.await;
                    return Err(TransferError::Cancelled);
                }
                res = reader.read_line(&mut line) => res,
            };
            match next {
                Ok(0) => break,
                Ok(_) => {}
                Err(err) => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    let _ = stderr_task.await;
                    return Err(TransferError::Network(format!(
                        "failed to read yt-dlp progress output: {err}"
                    )));
                }
            }
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix(FINAL_PREFIX) {
                let path = rest.trim();
                if !path.is_empty() {
                    final_path = Some(PathBuf::from(path));
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix(PROGRESS_PREFIX) {
                let mut parts = rest.split('|');
                let downloaded = parse_yt_number(parts.next()).unwrap_or(last_downloaded);
                let total = parse_yt_number(parts.next());
                let estimate = parse_yt_number(parts.next());
                let speed = parse_yt_number(parts.next()).unwrap_or(0);
                let resolved_total = total
                    .filter(|value| *value > 0)
                    .or_else(|| estimate.filter(|value| *value > 0))
                    .or(last_total);
                last_downloaded = downloaded;
                last_total = resolved_total;
                let segments = progress_segments(downloaded, resolved_total);
                ctx.db
                    .save_segments(req.id, &segments, downloaded)
                    .map_err(|err| {
                        TransferError::Io(format!("failed to checkpoint yt-dlp progress: {err}"))
                    })?;
                let _ = ctx.events.send(TransferEvent::Progress {
                    downloaded_bytes: downloaded,
                    total_bytes: resolved_total,
                    bytes_per_sec: speed,
                    segments: segments.clone(),
                });
                last_segments = segments;
            }
        }

        let status = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                let _ = stderr_task.await;
                return Err(TransferError::Cancelled);
            }
            res = child.wait() => res,
        }
        .map_err(|err| TransferError::Network(format!("failed to wait for yt-dlp: {err}")))?;
        let stderr_text = stderr_task.await.unwrap_or_default();

        if !status.success() {
            let detail = summarize_stderr(&stderr_text);
            return Err(TransferError::Network(format!(
                "yt-dlp failed ({}): {detail}",
                status
            )));
        }

        let final_path = final_path.ok_or_else(|| {
            TransferError::Network("yt-dlp did not report a final output path".to_string())
        })?;
        if !final_path.is_file() {
            return Err(TransferError::Io(format!(
                "yt-dlp reported final path that does not exist: {}",
                final_path.display()
            )));
        }
        let file_size = std::fs::metadata(&final_path)
            .map_err(|err| TransferError::Io(format!("failed to stat final file: {err}")))?
            .len();
        let total_bytes = if file_size > 0 { file_size } else { last_downloaded };
        let completed_segments = if last_segments.is_empty() {
            vec![completed_segment(total_bytes)]
        } else {
            let mut segments = last_segments;
            if let Some(last) = segments.last_mut() {
                last.downloaded_bytes = total_bytes;
                last.done = true;
                last.start_byte = 0;
                last.end_byte = total_bytes.saturating_sub(1);
            }
            segments
        };
        ctx.db
            .save_segments(req.id, &completed_segments, total_bytes)
            .map_err(|err| {
                TransferError::Io(format!("failed to save final segments: {err}"))
            })?;
        ctx.db
            .update_download_state(req.id, DownloadState::Completed, None)
            .map_err(|err| {
                TransferError::Io(format!("failed to mark download completed: {err}"))
            })?;

        let _ = ctx.events.send(TransferEvent::Completed {
            final_path: final_path.clone(),
            total_bytes,
        });
        Ok(final_path)
    }
}

#[async_trait]
impl TransferBackend for YtDlpBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::YtDlp
    }

    fn can_handle(&self, url: &str) -> bool {
        is_video_url(url)
    }

    async fn run(
        &self,
        req: TransferRequest,
        ctx: TransferContext,
    ) -> Result<PathBuf, TransferError> {
        let result = self.run_inner(&req, &ctx).await;
        match &result {
            Ok(_) => {}
            Err(TransferError::Cancelled) => {
                let _ = ctx
                    .db
                    .update_download_state(req.id, DownloadState::Paused, None);
                let _ = ctx.events.send(TransferEvent::Paused);
            }
            Err(err) => {
                let _ = ctx.db.update_download_state(
                    req.id,
                    DownloadState::Failed,
                    Some(&err.to_string()),
                );
                let _ = ctx.events.send(TransferEvent::Failed(err.clone()));
            }
        }
        result
    }
}

#[derive(Debug, Clone, Default)]
struct ProbeInfo {
    title: Option<String>,
    ext: Option<String>,
    total_bytes: Option<u64>,
}

fn parse_probe_json(stdout: &str) -> Result<ProbeInfo, TransferError> {
    let trimmed = stdout.trim();
    let json_text = if trimmed.starts_with('{') {
        trimmed
    } else {
        // Tolerate leading/trailing log lines around the JSON object.
        let start = trimmed.find('{').ok_or_else(|| {
            TransferError::Network("yt-dlp probe did not return JSON".to_string())
        })?;
        let end = trimmed.rfind('}').ok_or_else(|| {
            TransferError::Network("yt-dlp probe returned truncated JSON".to_string())
        })?;
        if end < start {
            return Err(TransferError::Network(
                "yt-dlp probe returned malformed JSON".to_string(),
            ));
        }
        &trimmed[start..=end]
    };
    let value: serde_json::Value = serde_json::from_str(json_text)
        .map_err(|err| TransferError::Network(format!("invalid yt-dlp probe JSON: {err}")))?;
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let ext = value
        .get("ext")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let total_bytes = value
        .get("filesize")
        .and_then(|v| v.as_u64())
        .filter(|v| *v > 0)
        .or_else(|| {
            value
                .get("filesize_approx")
                .and_then(|v| v.as_u64())
                .filter(|v| *v > 0)
        });
    Ok(ProbeInfo {
        title,
        ext,
        total_bytes,
    })
}

fn derive_probed_filename(explicit: Option<&str>, probe: &ProbeInfo) -> String {
    if let Some(name) = explicit {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return sanitize_filename(trimmed);
        }
    }
    let ext = probe.ext.clone().unwrap_or_else(|| "mp4".to_string());
    match &probe.title {
        Some(title) => {
            let stem = sanitize_filename(title);
            let stem = stem.trim_end_matches('.').to_string();
            let stem = if stem.is_empty() {
                "video".to_string()
            } else {
                stem
            };
            format!("{stem}.{ext}")
        }
        None => format!("video.{ext}"),
    }
}

fn output_template(dest_dir: &Path, explicit_filename: Option<&str>) -> String {
    let dir = dest_dir.to_string_lossy();
    if let Some(name) = explicit_filename {
        let sanitized = sanitize_filename(name.trim());
        let stem = Path::new(&sanitized)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "video".to_string());
        format!("{dir}/{stem}.%(ext)s")
    } else {
        format!("{dir}/%(title)s [%(id)s].%(ext)s")
    }
}

fn parse_yt_number(raw: Option<&str>) -> Option<u64> {
    let text = raw?.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("na") || text.eq_ignore_ascii_case("none") {
        return None;
    }
    let cleaned = text.replace(',', "");
    if let Ok(value) = cleaned.parse::<u64>() {
        return Some(value);
    }
    if let Ok(value) = cleaned.parse::<f64>() {
        if value.is_finite() && value >= 0.0 {
            return Some(value as u64);
        }
    }
    None
}

fn progress_segments(downloaded: u64, total: Option<u64>) -> Vec<SegmentState> {
    let (end_byte, done) = match total {
        Some(total) if total > 0 => (total.saturating_sub(1), downloaded >= total),
        _ => (downloaded.saturating_sub(1), false),
    };
    let downloaded_bytes = match total {
        Some(total) if total > 0 => downloaded.min(total),
        _ => downloaded,
    };
    vec![SegmentState {
        index: 0,
        start_byte: 0,
        end_byte,
        downloaded_bytes,
        done,
    }]
}

fn completed_segment(total_bytes: u64) -> SegmentState {
    SegmentState {
        index: 0,
        start_byte: 0,
        end_byte: total_bytes.saturating_sub(1),
        downloaded_bytes: total_bytes,
        done: true,
    }
}

fn summarize_stderr(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return "no stderr output".to_string();
    }
    let chosen = lines
        .iter()
        .rev()
        .find(|line| line.to_ascii_uppercase().contains("ERROR"))
        .copied()
        .unwrap_or_else(|| lines[lines.len() - 1]);
    chosen.chars().take(400).collect()
}
