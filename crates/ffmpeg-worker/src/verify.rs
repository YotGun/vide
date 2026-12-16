use crate::executor::{ExportError, run_cmd_cancellable};
use media_core::{ExportMode, ExportPlan, FrameIndex};
use media_index::{
    IndexError, count_video_packets, count_video_packets_cancellable, probe_media_cancellable,
    safe_input_arg,
};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn map_index_err(err: IndexError, prefix: Option<&str>) -> ExportError {
    match err {
        IndexError::Cancelled => ExportError::Cancelled,
        other => match prefix {
            Some(p) => ExportError::VerificationFailed(format!("{p}: {other}")),
            None => ExportError::VerificationFailed(other.to_string()),
        },
    }
}

fn map_cmd_err(err: ExportError) -> ExportError {
    match err {
        ExportError::Cancelled => ExportError::Cancelled,
        ExportError::VerificationFailed(msg) => ExportError::VerificationFailed(msg),
        other => ExportError::VerificationFailed(other.to_string()),
    }
}

fn unwrap_verify_msg(err: ExportError) -> String {
    match err {
        ExportError::VerificationFailed(msg) => msg,
        other => other.to_string(),
    }
}

/// Check duration and frame count, scanning packets only when a strict count is
/// required and the container header omits it.
pub fn verify_export_basic(
    ffprobe_path: &Path,
    output: &Path,
    expected_frames: usize,
    expected_duration_us: i64,
    strict_frame_count: bool,
) -> Result<usize, String> {
    verify_export_basic_cancellable(
        ffprobe_path,
        output,
        expected_frames,
        expected_duration_us,
        strict_frame_count,
        &AtomicBool::new(false),
    )
    .map_err(unwrap_verify_msg)
}

pub(crate) fn verify_export_basic_cancellable(
    ffprobe_path: &Path,
    output: &Path,
    expected_frames: usize,
    expected_duration_us: i64,
    strict_frame_count: bool,
    cancel: &AtomicBool,
) -> Result<usize, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let probe = probe_media_cancellable(ffprobe_path, output, cancel)
        .map_err(|e| map_index_err(e, None))?;
    if probe.video.is_none() {
        return Err(ExportError::VerificationFailed(
            "exported file has no video stream".into(),
        ));
    }
    // The video stream's own duration: subtitle cues or audio padding can extend the container's.
    if let Some(dur) = probe_video_duration_us(ffprobe_path, output, cancel)?.or(probe.duration_us)
    {
        // Allow up to 200ms tolerance for container muxer/audio-frame rounding
        let diff = (dur - expected_duration_us).abs();
        if diff > 200_000 {
            return Err(ExportError::VerificationFailed(format!(
                "duration mismatch: expected ~{expected_duration_us} us, got {dur} us"
            )));
        }
    }
    let count = if strict_frame_count {
        let fast_count = match probe_header_nb_frames(ffprobe_path, output, cancel)? {
            Some(n) => n,
            None => count_video_packets_cancellable(ffprobe_path, output, cancel)
                .map_err(|e| map_index_err(e, Some("could not count exported packets")))?,
        };
        if fast_count != expected_frames {
            return Err(ExportError::VerificationFailed(format!(
                "frame count mismatch: expected {expected_frames}, got {fast_count}"
            )));
        }
        fast_count
    } else {
        probe_header_nb_frames(ffprobe_path, output, cancel)?.unwrap_or(expected_frames)
    };
    Ok(count)
}

fn probe_video_duration_us(
    ffprobe_path: &Path,
    output: &Path,
    cancel: &AtomicBool,
) -> Result<Option<i64>, ExportError> {
    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=duration:stream_tags=DURATION",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
        "-i",
    ])
    .arg(safe_input_arg(output))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let out = match run_cmd_cancellable(&mut cmd, cancel) {
        Ok(out) => out,
        Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
        Err(_) => return Ok(None),
    };
    // `stream=duration` (MP4/TS) or Matroska's `DURATION` tag ("00:00:02.067000000").
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(parse_duration_secs)
        .find(|s| s.is_finite() && *s > 0.0)
        .map(|secs| (secs * 1_000_000.0).round() as i64))
}

fn parse_duration_secs(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(v) = s.parse::<f64>() {
        return Some(v);
    }
    let mut parts = s.split(':');
    let (h, m, sec) = (parts.next()?, parts.next()?, parts.next()?);
    Some(
        h.parse::<f64>().ok()? * 3600.0
            + m.parse::<f64>().ok()? * 60.0
            + sec.parse::<f64>().ok()?,
    )
}

/// Instant header-only `nb_frames` lookup (~20 ms, zero full-file packet scan).
fn probe_header_nb_frames(
    ffprobe_path: &Path,
    output: &Path,
    cancel: &AtomicBool,
) -> Result<Option<usize>, ExportError> {
    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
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
    .stderr(Stdio::null());
    let out = match run_cmd_cancellable(&mut cmd, cancel) {
        Ok(out) => out,
        Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
        Err(_) => return Ok(None),
    };
    if !out.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|&n| n > 0))
}

/// Small RGB thumbnail size used to compare exported frames with source frames.
const CMP_W: u32 = 320;
const CMP_H: u32 = 180;

/// Frame-level check that the export starts and ends on the selected frames.
///
/// Decodes the first and last exported frames and the source frames at the plan's in/out points
/// and compares them. Stream copies must match bit-exactly; re-encodes must match closely. For
/// copies and smart renders the stored size and display rotation must equal the source's, which
/// catches streams that mix orientations. Costs four single-frame decodes.
pub fn verify_export_frames(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    source: &Path,
    output: &Path,
    plan: &ExportPlan,
) -> Result<(), String> {
    verify_export_frames_cancellable(
        ffmpeg_path,
        ffprobe_path,
        source,
        output,
        plan,
        &AtomicBool::new(false),
    )
    .map_err(unwrap_verify_msg)
}

pub(crate) fn verify_export_frames_cancellable(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    source: &Path,
    output: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    if plan.mode == ExportMode::Gif {
        return Ok(());
    }
    let Some(src_v) = plan.probe.as_ref().and_then(|p| p.video.as_ref()) else {
        return Ok(());
    };

    if matches!(plan.mode, ExportMode::Copy | ExportMode::Smart) {
        let out = probe_media_cancellable(ffprobe_path, output, cancel)
            .map_err(|e| map_index_err(e, None))?;
        let out_v = out.video.ok_or_else(|| {
            ExportError::VerificationFailed("exported file has no video stream".into())
        })?;
        if (out_v.width, out_v.height) != (src_v.width, src_v.height) {
            return Err(ExportError::VerificationFailed(format!(
                "stored frame size changed: {}x{} -> {}x{}",
                src_v.width, src_v.height, out_v.width, out_v.height
            )));
        }
        if out_v.rotation.rem_euclid(360) != src_v.rotation.rem_euclid(360) {
            return Err(ExportError::VerificationFailed(format!(
                "display rotation changed: {} -> {}",
                src_v.rotation, out_v.rotation
            )));
        }
        // Every decoded frame must have one size (a spliced stream must not mix orientations).
        let sizes =
            distinct_decoded_sizes(ffprobe_path, output, plan, cancel)?.ok_or_else(|| {
                ExportError::VerificationFailed("could not verify decoded frame dimensions".into())
            })?;
        if sizes > 1 {
            return Err(ExportError::VerificationFailed(
                "exported stream mixes frame sizes".into(),
            ));
        }
    }

    let source_frame = |keyframe_us, offset_us| {
        decode_source_frame(ffmpeg_path, source, plan, keyframe_us, offset_us, cancel)
    };
    let [(in_kf, in_off), (out_kf, out_off)] = plan.verify_seek_us;
    let src_first = source_frame(in_kf, in_off)?;
    let src_last = source_frame(out_kf, out_off)?;
    let out_first = decode_output_frame(ffmpeg_path, output, false, cancel)?;
    let out_last = decode_output_frame(ffmpeg_path, output, true, cancel)?;

    let exact = plan.mode == ExportMode::Copy;
    for (label, a, b) in [
        ("first", &src_first, &out_first),
        ("last", &src_last, &out_last),
    ] {
        let sim = normalized_similarity(a, b);
        let ok = if exact { a == b } else { sim >= 0.97 };
        if !ok {
            return Err(ExportError::VerificationFailed(format!(
                "{label} exported frame does not match the selected source frame (similarity {sim:.4})"
            )));
        }
    }

    // Smart render: the first copied frame, where the copied middle joins the re-encoded
    // head. A copy that starts on a frame its decoder can't start from shows up here.
    if plan.mode == ExportMode::Smart
        && let (Some(head), Some(copy)) = (
            plan.segments.first(),
            plan.segments
                .iter()
                .find(|s| s.kind == media_core::SegmentKind::Copy),
        )
        && copy.start_frame > head.start_frame
    {
        // The decoder must get through the head and the first frames of the copied middle
        // without errors: a splice it can't decode drops frames there while the packet count
        // still matches.
        let join = copy.start_frame - head.start_frame;
        decode_without_errors(
            ffmpeg_path,
            output,
            (join + 90).min(plan.expected_frame_count),
            cancel,
        )?;
        let src_join = source_frame(copy.keyframe_seek_us, 0)?;
        let out_join = decode_output_frame_n(
            ffmpeg_path,
            output,
            copy.start_frame - head.start_frame,
            cancel,
        )?;
        let sim = normalized_similarity(&src_join, &out_join);
        if sim < 0.97 {
            return Err(ExportError::VerificationFailed(format!(
                "first copied frame of the smart render does not match the source (similarity {sim:.4})"
            )));
        }
    }
    Ok(())
}

/// Frames a player shows (after edit lists), counted by decoding the whole video stream.
pub fn verify_shown_frame_count(
    ffprobe_path: &Path,
    output: &Path,
    expected: usize,
) -> Result<usize, String> {
    verify_shown_frame_count_cancellable(ffprobe_path, output, expected, &AtomicBool::new(false))
        .map_err(unwrap_verify_msg)
}

pub(crate) fn verify_shown_frame_count_cancellable(
    ffprobe_path: &Path,
    output: &Path,
    expected: usize,
    cancel: &AtomicBool,
) -> Result<usize, ExportError> {
    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-count_frames",
        "-show_entries",
    ])
    .args(["stream=nb_read_frames", "-of", "csv=p=0", "-i"])
    .arg(safe_input_arg(output))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let out = run_cmd_cancellable(&mut cmd, cancel).map_err(map_cmd_err)?;
    let shown: usize = String::from_utf8_lossy(&out.stdout)
        .trim()
        .trim_end_matches(',')
        .parse()
        .map_err(|_| {
            ExportError::VerificationFailed("could not count the exported frames".to_string())
        })?;
    if shown != expected {
        return Err(ExportError::VerificationFailed(format!(
            "frame count mismatch: expected {expected}, got {shown}"
        )));
    }
    Ok(shown)
}

/// Decode the first `frames` frames of `output`; any decoder error fails.
fn decode_without_errors(
    ffmpeg_path: &Path,
    output: &Path,
    frames: usize,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
        .arg(safe_input_arg(output))
        .args([
            "-map",
            "0:v:0",
            "-frames:v",
            &frames.to_string(),
            "-f",
            "rawvideo",
            "-s",
            "16x16",
            "-y",
        ])
        .arg(if cfg!(windows) { "NUL" } else { "/dev/null" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let out = run_cmd_cancellable(&mut cmd, cancel).map_err(map_cmd_err)?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Decoder messages carry the codec's log prefix ("[h264 @ 0x...]").
    let decoder_error = stderr.lines().find(|l| {
        l.starts_with("[h264 @") || l.starts_with("[hevc @") || l.contains("rror while decoding")
    });
    if !out.status.success() || decoder_error.is_some() {
        return Err(ExportError::VerificationFailed(format!(
            "exported video does not decode cleanly: {}",
            decoder_error.unwrap_or(stderr.trim())
        )));
    }
    Ok(())
}

/// Exported frame number `n` (presentation order, from 0).
fn decode_output_frame_n(
    ffmpeg_path: &Path,
    output: &Path,
    n: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
        .arg(safe_input_arg(output))
        .args([
            "-map",
            "0:v:0",
            "-vf",
            &format!("select=eq(n\\,{n}),scale={CMP_W}:{CMP_H}:flags=area"),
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
        .stderr(Stdio::piped());
    let out = run_cmd_cancellable(&mut cmd, cancel).map_err(map_cmd_err)?;
    let want = (CMP_W * CMP_H * 3) as usize;
    if !out.status.success() || out.stdout.len() < want {
        return Err(ExportError::VerificationFailed(format!(
            "could not decode exported frame {n}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout[..want].to_vec())
}

fn rgb_thumb_args() -> [String; 10] {
    [
        "-vf".into(),
        format!("scale={CMP_W}:{CMP_H}:flags=area"),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "-an".into(),
        "pipe:1".into(),
    ]
}

fn run_thumb(mut cmd: Command, what: &str, cancel: &AtomicBool) -> Result<Vec<u8>, ExportError> {
    cmd.args(rgb_thumb_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = run_cmd_cancellable(&mut cmd, cancel).map_err(map_cmd_err)?;
    let want = (CMP_W * CMP_H * 3) as usize;
    if !out.status.success() || out.stdout.len() < want {
        return Err(ExportError::VerificationFailed(format!(
            "could not decode {what}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout[out.stdout.len() - want..].to_vec())
}

/// Source frame: seek to its GOP keyframe (source PTS in µs), then decode `offset_us` further.
fn decode_source_frame(
    ffmpeg_path: &Path,
    source: &Path,
    plan: &ExportPlan,
    keyframe_us: i64,
    offset_us: i64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    cmd.args(crate::executor::video_seek_args(
        plan,
        source,
        keyframe_us,
        keyframe_us + offset_us,
    ));
    run_thumb(cmd, "source frame", cancel)
}

/// First exported frame, or the last one (decoding only the final seconds).
fn decode_output_frame(
    ffmpeg_path: &Path,
    output: &Path,
    last: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    if last {
        cmd.args(["-sseof", "-3"]);
    }
    cmd.arg("-i").arg(safe_input_arg(output));
    if last {
        // Keep every frame of the tail; keep the final frame from stdout.
        let mut args = rgb_thumb_args().to_vec();
        args.retain(|a| a != "-frames:v" && a != "1");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let out = run_cmd_cancellable(&mut cmd, cancel).map_err(map_cmd_err)?;
        let want = (CMP_W * CMP_H * 3) as usize;
        if !out.status.success() || out.stdout.len() < want {
            return Err(ExportError::VerificationFailed(format!(
                "could not decode last exported frame: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        return Ok(out.stdout[out.stdout.len() - want..].to_vec());
    }
    run_thumb(cmd, "first exported frame", cancel)
}

/// Build `-read_intervals` covering every segment boundary plus the tail for long clips.
fn decoded_size_intervals(plan: &ExportPlan) -> Option<String> {
    // Short clips (<= 300 frames) decode every frame directly in tens of milliseconds.
    if plan.expected_frame_count <= 300 {
        return None;
    }
    let first_start = plan.segments.first().map(|s| s.start_us).unwrap_or(0);
    let mut intervals = vec!["%+#2".to_string()];
    let mut last_sec = 0.0_f64;
    for seg in plan.segments.iter().skip(1) {
        let offset_s = ((seg.start_us - first_start).max(0) as f64) / 1_000_000.0;
        if offset_s > last_sec + 0.05 {
            intervals.push(format!("{offset_s:.3}%+#2"));
            last_sec = offset_s;
        }
    }
    if plan.expected_duration_us > 1_500_000 {
        let tail_s = ((plan.expected_duration_us - 1_000_000).max(0) as f64) / 1_000_000.0;
        if tail_s > last_sec + 0.25 {
            intervals.push(format!("{tail_s:.3}%+#2"));
        }
    }
    Some(intervals.join(","))
}

/// Number of distinct decoded frame sizes in the first video stream.
fn distinct_decoded_sizes(
    ffprobe_path: &Path,
    output: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<Option<usize>, ExportError> {
    let mut cmd = Command::new(ffprobe_path);
    cmd.args(["-v", "error", "-select_streams", "v:0"]);
    if let Some(intervals) = decoded_size_intervals(plan) {
        cmd.args(["-read_intervals", &intervals]);
    }
    cmd.args([
        "-show_entries",
        "frame=width,height",
        "-of",
        "csv=p=0",
        "-i",
    ])
    .arg(safe_input_arg(output))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let out = match run_cmd_cancellable(&mut cmd, cancel) {
        Ok(out) => out,
        Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
        Err(_) => return Ok(None),
    };
    if !out.status.success() {
        return Ok(None);
    }
    Ok(decoded_size_count(&String::from_utf8_lossy(&out.stdout)))
}

fn decoded_size_count(csv: &str) -> Option<usize> {
    // Older ffprobe versions append side data (e.g. H.264 SEI) to some frame rows.
    // Only the first two CSV columns describe the dimensions.
    let mut sizes = std::collections::HashSet::new();
    for line in csv.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let mut fields = line.split(',');
        let width = fields.next()?.parse::<u32>().ok()?;
        let height = fields.next()?.parse::<u32>().ok()?;
        sizes.insert((width, height));
    }
    (!sizes.is_empty()).then_some(sizes.len())
}

#[test]
fn frame_dimensions_ignore_ffprobe_side_data() {
    let csv = "320,180,H.26[45] User Data Unregistered SEI message\n\n320,180,\n320,180\n";
    assert_eq!(decoded_size_count(""), None);
    assert_eq!(decoded_size_count(csv), Some(1));
    assert_eq!(decoded_size_count(&format!("{csv}180,320\n")), Some(2));
}

#[test]
fn decoded_size_intervals_samples_long_clips_at_segment_boundaries() {
    use media_core::{ExportSegment, GifSettings, SegmentKind};
    let make_seg = |kind, start_us, end_us, start_frame, end_frame_exclusive| ExportSegment {
        kind,
        start_us,
        end_us,
        keyframe_seek_us: start_us,
        seek_us: start_us,
        duration_us: end_us - start_us,
        start_frame,
        end_frame_exclusive,
    };
    let mut plan = ExportPlan {
        mode: ExportMode::Smart,
        segments: vec![
            make_seg(SegmentKind::Reencode, 500_000, 1_500_000, 15, 45),
            make_seg(SegmentKind::Copy, 1_500_000, 19_500_000, 45, 585),
            make_seg(SegmentKind::Reencode, 19_500_000, 20_500_000, 585, 615),
        ],
        expected_frame_count: 150,
        expected_duration_us: 5_000_000,
        container: "mp4".into(),
        ui_label: String::new(),
        estimated_size_bytes: 0,
        video_encoder: None,
        encoder_args: vec![],
        streams: vec![],
        gif: GifSettings::default(),
        probe: None,
        verify_seek_us: [(0, 0), (0, 0)],
        edit_list: None,
    };
    assert_eq!(decoded_size_intervals(&plan), None);
    plan.expected_frame_count = 600;
    plan.expected_duration_us = 20_000_000;
    assert_eq!(
        decoded_size_intervals(&plan).as_deref(),
        Some("%+#2,1.000%+#2,19.000%+#2")
    );
    plan.segments.truncate(1);
    assert_eq!(
        decoded_size_intervals(&plan).as_deref(),
        Some("%+#2,19.000%+#2")
    );
}

#[test]
fn verification_helpers_abort_immediately_when_cancelled() {
    use media_core::GifSettings;
    let cancel = AtomicBool::new(true);
    let dummy = Path::new("nonexistent");
    let plan = ExportPlan {
        mode: ExportMode::Copy,
        segments: vec![],
        expected_frame_count: 10,
        expected_duration_us: 1_000_000,
        container: "mp4".into(),
        ui_label: String::new(),
        estimated_size_bytes: 0,
        video_encoder: None,
        encoder_args: vec![],
        streams: vec![],
        gif: GifSettings::default(),
        probe: None,
        verify_seek_us: [(0, 0), (0, 0)],
        edit_list: None,
    };
    assert!(matches!(
        verify_export_basic_cancellable(dummy, dummy, 10, 1_000_000, true, &cancel),
        Err(ExportError::Cancelled)
    ));
    assert!(matches!(
        verify_shown_frame_count_cancellable(dummy, dummy, 10, &cancel),
        Err(ExportError::Cancelled)
    ));
    assert!(matches!(
        verify_export_frames_cancellable(dummy, dummy, dummy, dummy, &plan, &cancel),
        Err(ExportError::Cancelled)
    ));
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
        .args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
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
