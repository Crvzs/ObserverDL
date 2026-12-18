//! End-to-end screenshot pipeline tests for all six deterministic UI states.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use observerdl_app::fixtures::SCREENSHOT_STATES;
use tempfile::tempdir;

struct PngStats {
    width: u32,
    height: u32,
    file_size: usize,
    luminance_variance: f64,
    bytes: Vec<u8>,
}

fn inspect_png(path: &Path, min_width: u32, min_height: u32) -> PngStats {
    let bytes = std::fs::read(path).expect("read screenshot PNG");
    assert!(
        bytes.len() > 10_000,
        "{} is suspiciously small ({} bytes)",
        path.display(),
        bytes.len()
    );
    assert_eq!(
        &bytes[..8],
        b"\x89PNG\r\n\x1a\n",
        "{} is not a PNG",
        path.display()
    );

    let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
    let mut decoder = decoder.read_info().expect("parse PNG header");
    let output_size = decoder
        .output_buffer_size()
        .expect("determine PNG output buffer size");
    let mut buffer = vec![0u8; output_size];
    let frame = decoder.next_frame(&mut buffer).expect("decode PNG frame");
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    assert_eq!(frame.bit_depth, png::BitDepth::Eight);
    assert!(
        frame.width >= min_width && frame.height >= min_height,
        "{} is {}x{}, expected at least {min_width}x{min_height}",
        path.display(),
        frame.width,
        frame.height
    );
    assert!(frame.width >= 800 && frame.height >= 600);

    let pixels = &buffer[..frame.buffer_size()];
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut count = 0u64;
    let mut sampled_colors = HashSet::new();
    for (index, pixel) in pixels.chunks_exact(4).enumerate() {
        let (r, g, b) = (pixel[0] as f64, pixel[1] as f64, pixel[2] as f64);
        let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        sum += luminance;
        sum_sq += luminance * luminance;
        count += 1;
        if index % 5 == 0 {
            sampled_colors.insert(u32::from_be_bytes([pixel[0], pixel[1], pixel[2], 0]));
        }
    }
    let mean = sum / count as f64;
    let variance = (sum_sq / count as f64) - mean * mean;
    assert!(
        variance > 100.0,
        "{} looks blank/uniform (luminance variance {variance:.2})",
        path.display()
    );
    assert!(
        sampled_colors.len() > 32,
        "{} has too few sampled colors ({})",
        path.display(),
        sampled_colors.len()
    );

    PngStats {
        width: frame.width,
        height: frame.height,
        file_size: bytes.len(),
        luminance_variance: variance,
        bytes,
    }
}

#[test]
fn screenshot_all_six_states_produce_real_distinct_non_blank_pngs() {
    let bin = env!("CARGO_BIN_EXE_observerdl");
    let dir = tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let mut seen_pngs = HashSet::new();

    for (index, state) in SCREENSHOT_STATES.iter().enumerate() {
        let out = dir.path().join(format!("{state}.png"));
        // Exercise the default size for the first state and an explicit size for the rest.
        // Note: Windows clamps top-level windows to the active monitor resolution (e.g.
        // 1024x768 on headless CI VMs), so validate against the minimum usable floor (800x600).
        let arg_size = if index == 0 { "1280x800" } else { "960x660" };
        let output = Command::new(bin)
            .arg("--data-dir")
            .arg(&data_dir)
            .arg("--screenshot")
            .arg(&out)
            .arg("--screenshot-state")
            .arg(state)
            .arg("--screenshot-size")
            .arg(arg_size)
            .output()
            .expect("spawn observerdl --screenshot");
        assert!(
            output.status.success(),
            "state `{state}` failed with {:?}\nstdout: {}\nstderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(out.is_file(), "state `{state}` did not write a PNG");

        let stats = inspect_png(&out, 800, 600);
        assert!(
            stats.file_size > 20_000,
            "state `{state}` PNG is too trivial ({} bytes)",
            stats.file_size
        );
        assert!(
            stats.luminance_variance > 100.0,
            "state `{state}` PNG is near-uniform"
        );
        assert!(
            stats.width >= 800 && stats.height >= 600,
            "state `{state}` produced undersized PNG {}x{}",
            stats.width,
            stats.height
        );
        seen_pngs.insert(stats.bytes);
    }

    assert_eq!(
        seen_pngs.len(),
        SCREENSHOT_STATES.len(),
        "each screenshot state must render distinct content"
    );
}

#[test]
fn screenshot_rejects_unknown_states_and_undersized_viewports() {
    let bin = env!("CARGO_BIN_EXE_observerdl");
    let dir = tempdir().unwrap();

    let bad_state_out = dir.path().join("bad-state.png");
    let output = Command::new(bin)
        .arg("--screenshot")
        .arg(&bad_state_out)
        .arg("--screenshot-state")
        .arg("not-a-state")
        .output()
        .expect("spawn screenshot validation");
    assert!(!output.status.success());
    assert!(!bad_state_out.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown --screenshot-state"),
        "unexpected stderr: {stderr}"
    );

    let tiny_out = dir.path().join("tiny.png");
    let output = Command::new(bin)
        .arg("--screenshot")
        .arg(&tiny_out)
        .arg("--screenshot-state")
        .arg("grabber")
        .arg("--screenshot-size")
        .arg("640x480")
        .output()
        .expect("spawn screenshot validation");
    assert!(!output.status.success());
    assert!(!tiny_out.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("at least 800x600"),
        "unexpected stderr: {stderr}"
    );

    let help = Command::new(bin)
        .arg("--help")
        .output()
        .expect("spawn observerdl --help");
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for flag in [
        "--data-dir",
        "--screenshot",
        "--screenshot-state",
        "--screenshot-size",
    ] {
        assert!(stdout.contains(flag), "--help missing {flag}: {stdout}");
    }
}
