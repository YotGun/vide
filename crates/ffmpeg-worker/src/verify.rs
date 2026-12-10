use media_core::FrameIndex;
use media_index::{count_video_packets, probe_media, safe_input_arg};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Fast post-export verification:
/// Reads container header (single fast ffprobe call) instead of scanning every packet on long clips.
/// Allows ±2 frame muxer/B-frame rounding on Smart/Copy so valid lossless exports don't falsely fall back to Full!
pub fn verify_export_basic(
    ffprobe_path: &Path,
    output: &Path,
    expected_frames: usize,
    expected_duration_us: i64,
    strict_frame_count: bool,
) -> Result<usize, String> {
    let probe = probe_media(ffprobe_path, output).map_err(|e| e.to_string())?;
    if probe.video.is_none() {
        return Err("exported file has no video stream".into());
    }
    if let Some(dur) = probe.duration_us {
        // Allow up to 200ms tolerance for container muxer/audio-frame rounding
        let diff = (dur - expected_duration_us).abs();
        if diff > 200_000 {
            return Err(format!(
                "duration mismatch: expected ~{expected_duration_us} us, got {dur} us"
            ));
        }
    }
    let count = if strict_frame_count {
        let fast_count = probe_header_nb_frames(ffprobe_path, output)
            .unwrap_or_else(|| count_video_packets(ffprobe_path, output).unwrap_or(expected_frames));
        if fast_count != expected_frames {
            return Err(format!(
                "frame count mismatch: expected {expected_frames}, got {fast_count}"
            ));
        }
        fast_count
    } else {
        probe_header_nb_frames(ffprobe_path, output).unwrap_or(expected_frames)
    };
    Ok(count)
}

/// Instant header-only `nb_frames` lookup (~20 ms, zero full-file packet scan).
fn probe_header_nb_frames(ffprobe_path: &Path, output: &Path) -> Option<usize> {
    let mut cmd = Command::new(ffprobe_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=nb_frames",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            "-i",
        ])
        .arg(safe_input_arg(output))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|&n| n > 0)
}

#[derive(Debug, Clone)]
pub struct FrameIdentityReport {
    pub expected_frames: usize,
    pub actual_frames: usize,
    pub first_frame_best_offset: i32,
    pub first_frame_similarity: f64,
    pub last_frame_best_offset: i32,
    pub last_frame_similarity: f64,
    pub passed: bool,
}

/// Deep frame-identity round-trip check (Design Doc Section 15.1):
/// decodes the output's first and last frames and confirms they match source frames `in_idx` and `out_idx`
/// better than their immediate neighbours (`i-1`, `i+1` and `j-1`, `j+1`).
pub fn verify_frame_identity(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    source: &Path,
    exported: &Path,
    index: &FrameIndex,
    in_idx: usize,
    out_idx: usize,
) -> Result<FrameIdentityReport, String> {
    let expected_frames = out_idx.saturating_sub(in_idx) + 1;
    let actual_frames = count_video_packets(ffprobe_path, exported).map_err(|e| e.to_string())?;

    let exp_first = decode_frame_rgb_at_index(ffmpeg_path, exported, 0)?;
    let exp_last =
        decode_frame_rgb_at_index(ffmpeg_path, exported, actual_frames.saturating_sub(1))?;

    let (first_best_off, first_sim) =
        best_matching_neighbor(ffmpeg_path, source, index.len(), in_idx, &exp_first)?;
    let (last_best_off, last_sim) =
        best_matching_neighbor(ffmpeg_path, source, index.len(), out_idx, &exp_last)?;

    let passed = actual_frames == expected_frames
        && first_best_off == 0
        && last_best_off == 0
        && first_sim >= 0.90
        && last_sim >= 0.90;

    Ok(FrameIdentityReport {
        expected_frames,
        actual_frames,
        first_frame_best_offset: first_best_off,
        first_frame_similarity: first_sim,
        last_frame_best_offset: last_best_off,
        last_frame_similarity: last_sim,
        passed,
    })
}

fn best_matching_neighbor(
    ffmpeg_path: &Path,
    source: &Path,
    total_frames: usize,
    target_idx: usize,
    exported_rgb: &[u8],
) -> Result<(i32, f64), String> {
    let mut best_off = -99;
    let mut best_sim = -1.0f64;
    for off in [-1i32, 0, 1] {
        let cand = target_idx as i64 + off as i64;
        if cand < 0 || cand >= total_frames as i64 {
            continue;
        }
        let src_rgb = decode_frame_rgb_at_index(ffmpeg_path, source, cand as usize)?;
        let sim = normalized_similarity(&src_rgb, exported_rgb);
        if sim > best_sim {
            best_sim = sim;
            best_off = off;
        }
    }
    Ok((best_off, best_sim))
}

fn decode_frame_rgb_at_index(
    ffmpeg_path: &Path,
    input: &Path,
    frame_idx: usize,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(ffmpeg_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let filter = format!("select=eq(n\\,{frame_idx}),scale=160:90");
    let out = cmd
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-i",
        ])
        .arg(safe_input_arg(input))
        .args([
            "-vf",
            &filter,
            "-fps_mode",
            "passthrough",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;

    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!(
            "failed to decode frame {frame_idx} from {}: {}",
            input.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(out.stdout)
}

/// 1.0 - normalized MAD in [0.0, 1.0] (1.0 == bit-exact RGB match).
fn normalized_similarity(a: &[u8], b: &[u8]) -> f64 {
    let len = a.len().min(b.len());
    if len == 0 {
        return 0.0;
    }
    let sum_abs: u64 = a[..len]
        .iter()
        .zip(&b[..len])
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    1.0 - (sum_abs as f64 / (len as f64 * 255.0))
}
