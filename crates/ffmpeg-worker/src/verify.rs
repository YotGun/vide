use crate::executor::{ExportError, decodes_on_gpu, run_cmd_cancellable};
use media_core::{ExportMode, ExportPlan, FrameIndex, SegmentKind, VideoStreamInfo};
use media_index::{
    IndexError, count_video_packets, count_video_packets_cancellable, probe_media_cancellable,
    probe_with_counts, safe_input_arg,
};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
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

pub(crate) fn map_cmd_err(err: ExportError) -> ExportError {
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
    .map(|(count, _)| count)
    .map_err(unwrap_verify_msg)
}

pub(crate) fn verify_export_basic_cancellable(
    ffprobe_path: &Path,
    output: &Path,
    expected_frames: usize,
    expected_duration_us: i64,
    strict_frame_count: bool,
    cancel: &AtomicBool,
) -> Result<(usize, VideoStreamInfo), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let (probe, counts) =
        probe_with_counts(ffprobe_path, output, cancel).map_err(|e| map_index_err(e, None))?;
    let Some(video) = probe.video else {
        return Err(ExportError::VerificationFailed(
            "exported file has no video stream".into(),
        ));
    };
    // The video stream's own duration: subtitle cues or audio padding can extend the container's.
    if let Some(dur) = counts.duration_us.or(probe.duration_us) {
        // Allow up to 200ms tolerance for container muxer/audio-frame rounding
        let diff = (dur - expected_duration_us).abs();
        if diff > 200_000 {
            return Err(ExportError::VerificationFailed(format!(
                "duration mismatch: expected ~{expected_duration_us} us, got {dur} us"
            )));
        }
    }
    let count = if strict_frame_count {
        let fast_count = match counts.frames {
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
        counts.frames.unwrap_or(expected_frames)
    };
    Ok((count, video))
}

/// Small RGB thumbnail size used to compare exported frames with source frames.
pub(crate) const CMP_W: u32 = 320;
pub(crate) const CMP_H: u32 = 180;

/// Frame-level check that the export starts and ends on the selected frames.
///
/// Decodes the first and last exported frames and the source frames at the plan's in/out points
/// and compares them. Stream copies must match bit-exactly; re-encodes must match closely. For
/// copies and smart renders the stored size and display rotation must equal the source's, which
/// catches streams that mix orientations. Every joined part is checked the same way.
pub fn verify_export_frames(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    source: &Path,
    output: &Path,
    plan: &ExportPlan,
) -> Result<(), String> {
    let cancel = &AtomicBool::new(false);
    source_frames(ffmpeg_path, source, plan, cancel)
        .and_then(|src| verify_output(ffmpeg_path, ffprobe_path, output, plan, &src, cancel))
        .map(|_| ())
        .map_err(unwrap_verify_msg)
}

/// Frames before the first copied packet of a smart render, when it starts with an encoded head.
fn head_frames(plan: &ExportPlan) -> Option<usize> {
    if plan.mode != ExportMode::Smart || !plan.spans.is_empty() {
        return None;
    }
    let head = plan.segments.first()?;
    let copy = first_copy(&plan.segments)?;
    (copy.start_frame > head.start_frame).then(|| copy.start_frame - head.start_frame)
}

fn first_copy(segments: &[media_core::ExportSegment]) -> Option<&media_core::ExportSegment> {
    segments.iter().find(|s| s.kind == SegmentKind::Copy)
}

/// The source frames [`verify_output`] compares with: the first and last frame of every part,
/// then the frame where a smart render starts copying. They don't depend on the output, so the
/// caller can decode them while it is being written.
pub(crate) fn source_frames(
    ffmpeg_path: &Path,
    source: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<u8>>, ExportError> {
    let gif = plan.mode == ExportMode::Gif;
    if gif && !decodes_on_gpu(plan) || plan.probe.as_ref().is_none_or(|p| p.video.is_none()) {
        return Ok(Vec::new());
    }
    let mut points: Vec<(i64, i64)> = if plan.spans.is_empty() {
        plan.verify_seek_us.to_vec()
    } else {
        plan.spans.iter().flat_map(|s| s.verify_seek_us).collect()
    };
    if head_frames(plan).is_some()
        && let Some(copy) = first_copy(&plan.segments)
    {
        // A copy seeks to just after its first frame; decoding it starts as long before.
        points.push((copy.keyframe_seek_us, 2 * copy.start_us - copy.seek_us));
    }
    if gif {
        // The last picture of a GIF is rarely the last frame.
        points.truncate(1);
    }
    let frames = Mutex::new(vec![Vec::new(); points.len()]);
    crate::join::run_pool(
        &points,
        crate::join::io_workers(),
        |i, &(keyframe, target)| {
            let frame = decode_source_frame(ffmpeg_path, source, plan, keyframe, target, cancel)?;
            frames.lock().unwrap()[i] = frame;
            Ok(())
        },
    )?;
    Ok(frames.into_inner().unwrap())
}

enum Check {
    /// See [`verify_header`].
    Header,
    /// Frames left after the edit list.
    Shown,
    /// One decoded frame size everywhere.
    Sizes,
    /// First frame, and through the start of the copied packets.
    Head,
    Last,
    /// First or last frame of a joined part.
    PartEnd(usize, usize),
    /// A joined part decodes across the point where its copied packets start.
    PartClean(usize),
}

/// Check a finished export against its plan. The checks don't depend on each other, so they run
/// side by side. Returns the number of frames.
pub(crate) fn verify_output(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    output: &Path,
    plan: &ExportPlan,
    source: &[Vec<u8>],
    cancel: &AtomicBool,
) -> Result<usize, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    if plan.mode == ExportMode::Gif {
        if let Some(first) = source.first() {
            let shown = decode_output_frame(ffmpeg_path, output, false, cancel)?;
            looks_like("first", first, &shown)?;
        }
        return Ok(plan.expected_frame_count);
    }
    let joined = !plan.spans.is_empty();
    let copied = matches!(plan.mode, ExportMode::Copy | ExportMode::Smart);
    let src_v = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    let mut checks = vec![Check::Header];
    if plan.edit_list.is_some() {
        checks.push(Check::Shown);
    }
    let start = if src_v.is_some() {
        if copied {
            checks.push(Check::Sizes);
        }
        if joined {
            for i in 0..plan.spans.len() {
                checks.extend([Check::PartEnd(i, 0), Check::PartEnd(i, 1)]);
                checks.push(Check::PartClean(i));
            }
            joined_start(ffprobe_path, output, plan, cancel)?
        } else {
            checks.extend([Check::Head, Check::Last]);
            0
        }
    } else {
        0
    };
    let ts = plan.container == "ts";

    let count = Mutex::new(plan.expected_frame_count);
    let compare = |what: &dyn Fn() -> String, a: &[u8], b: &[u8]| {
        let sim = normalized_similarity(a, b);
        let ok = if plan.mode == ExportMode::Copy {
            a == b
        } else {
            sim >= 0.97
        };
        if ok {
            Ok(())
        } else {
            Err(ExportError::VerificationFailed(format!(
                "{} does not match the source (similarity {sim:.4})",
                what()
            )))
        }
    };
    crate::join::run_pool(
        &checks,
        crate::join::io_workers(),
        |_, check| match *check {
            Check::Header => {
                let n = verify_header(ffprobe_path, output, plan, cancel)?;
                if plan.edit_list.is_none() {
                    *count.lock().unwrap() = n;
                }
                Ok(())
            }
            Check::Shown => verify_shown_frame_count_cancellable(
                ffprobe_path,
                output,
                plan.expected_frame_count,
                cancel,
            )
            .map(|_| ()),
            Check::Sizes => {
                // Every decoded frame must have one size (a spliced stream must not mix orientations).
                match distinct_decoded_sizes(ffprobe_path, output, plan, cancel)? {
                    Some(1) => Ok(()),
                    Some(_) => Err(ExportError::VerificationFailed(
                        "exported stream mixes frame sizes".into(),
                    )),
                    None => Err(ExportError::VerificationFailed(
                        "could not verify decoded frame dimensions".into(),
                    )),
                }
            }
            Check::Head => match head_frames(plan) {
                None => {
                    let first = decode_output_frame(ffmpeg_path, output, false, cancel)?;
                    compare(&|| "first exported frame".into(), &source[0], &first)
                }
                // The decoder must get through the head and the first frames of the copied middle
                // without errors: a splice it can't decode drops frames there while the packet count
                // still matches. A copy that starts on a frame its decoder can't start from shows up
                // in the first copied frame.
                Some(join) => {
                    let frames = (join + 90).min(plan.expected_frame_count);
                    let [first, copied] = decode_head(ffmpeg_path, output, join, frames, cancel)?;
                    compare(&|| "first exported frame".into(), &source[0], &first)?;
                    compare(
                        &|| "first copied frame of the smart render".into(),
                        &source[2],
                        &copied,
                    )
                }
            },
            Check::Last => {
                let last = decode_output_frame(ffmpeg_path, output, true, cancel)?;
                compare(&|| "last exported frame".into(), &source[1], &last)
            }
            Check::PartEnd(i, end) => {
                let us = crate::join::output_seeks_us(&plan.spans[i])[end];
                let frame = joined_frame(ffmpeg_path, output, us, start, ts, cancel)?;
                let what = || {
                    let label = ["first", "last"][end];
                    format!("{label} frame of segment {}", i + 1)
                };
                compare(&what, &source[i * 2 + end], &frame)
            }
            Check::PartClean(i) => {
                // Where the packets of this part were joined, every frame must decode cleanly.
                // (MPEG-TS can't be cut there exactly; its parts were checked before the mux.)
                let span = &plan.spans[i];
                let segments =
                    &plan.segments[span.first_segment..span.first_segment + span.segments];
                match first_copy(segments) {
                    Some(copy) if !ts => {
                        let head = copy.start_frame - segments[0].start_frame;
                        decode_without_errors(
                            ffmpeg_path,
                            output,
                            start + crate::join::output_seeks_us(span)[0],
                            (head + 90).min(span.frames),
                            cancel,
                        )
                    }
                    _ => Ok(()),
                }
            }
        },
    )?;
    Ok(count.into_inner().unwrap())
}

/// Duration, frame count, stored size and rotation from the header. Returns the frame count.
pub(crate) fn verify_header(
    ffprobe_path: &Path,
    output: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<usize, ExportError> {
    let copied = matches!(plan.mode, ExportMode::Copy | ExportMode::Smart);
    // A decoder on the GPU that runs out of memory skips frames without an error.
    let strict =
        !plan.spans.is_empty() || copied && plan.edit_list.is_none() || decodes_on_gpu(plan);
    let (frames, out_v) = verify_export_basic_cancellable(
        ffprobe_path,
        output,
        plan.expected_frame_count,
        plan.expected_duration_us,
        strict,
        cancel,
    )?;
    match plan.probe.as_ref().and_then(|p| p.video.as_ref()) {
        Some(src_v) if copied => same_geometry(src_v, &out_v)?,
        _ => {}
    }
    Ok(frames)
}

/// A frame that was scaled, compressed hard or reduced to 256 colours still resembles its source.
/// A picture the GPU decoded wrongly doesn't.
fn looks_like(label: &str, source: &[u8], output: &[u8]) -> Result<(), ExportError> {
    let sim = normalized_similarity(source, output);
    if sim >= 0.9 {
        return Ok(());
    }
    Err(ExportError::VerificationFailed(format!(
        "{label} frame does not look like the source (similarity {sim:.4})"
    )))
}

/// Check that a compressed export starts and ends on the pictures of `source`.
pub(crate) fn verify_resemblance(
    ffmpeg_path: &Path,
    output: &Path,
    source: &[Vec<u8>],
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let (Some(first), Some(last)) = (source.first(), source.last()) else {
        return Ok(());
    };
    let ends = [("first", first, false), ("last", last, true)];
    crate::join::run_pool(&ends, ends.len(), |_, &(label, frame, last)| {
        looks_like(
            label,
            frame,
            &decode_output_frame(ffmpeg_path, output, last, cancel)?,
        )
    })
}

/// Copied packets keep the source's stored size, so the output must too, with the same rotation.
fn same_geometry(src_v: &VideoStreamInfo, out_v: &VideoStreamInfo) -> Result<(), ExportError> {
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
    Ok(())
}

/// MPEG-TS lands anywhere when it seeks, and decoding only starts at the next keyframe. Start
/// this far before a frame there and pick it by its own timestamp.
const TS_PREROLL_US: i64 = 12_000_000;

/// Where the picture of a joined output starts on the file's clock. MP4 and MOV always start at 0.
/// FFmpeg 5 moves MKV and WebM later by the audio lead-in.
fn joined_start(
    ffprobe_path: &Path,
    output: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<i64, ExportError> {
    if !matches!(plan.container.as_str(), "ts" | "mkv" | "webm") {
        return Ok(0);
    }
    let video = probe_media_cancellable(ffprobe_path, output, cancel)
        .map_err(|e| map_index_err(e, None))?
        .video;
    let start = video.and_then(|v| {
        let ts = media_core::MediaTimestamp::new(v.start_time?, v.time_base);
        Some(ts.to_micros())
    });
    Ok(start.unwrap_or(0))
}

/// Seek a joined output to `us` on the file's clock. A plain `-ss` counts from the earliest
/// stream instead, which for MKV and WebM in FFmpeg 5 and 6 is the audio lead-in.
pub(crate) fn joined_seek(cmd: &mut Command, us: i64) {
    cmd.args(["-seek_timestamp", "1", "-ss"])
        .arg(crate::executor::format_us_seconds(us));
}

/// The frame a joined output shows at `us`.
fn joined_frame(
    ffmpeg_path: &Path,
    output: &Path,
    us: i64,
    start: i64,
    ts: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    let secs = crate::executor::format_us_seconds;
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    if ts {
        cmd.args(["-copyts", "-ss"])
            .arg(secs(us - TS_PREROLL_US))
            .arg("-i")
            .arg(safe_input_arg(output))
            .arg("-ss")
            .arg(secs(start + us));
    } else {
        joined_seek(&mut cmd, start + us);
        cmd.arg("-i").arg(safe_input_arg(output));
    }
    run_thumb(cmd, "joined frame", cancel)
}

/// Frames a player shows (after edit lists). The demuxer marks the packets an edit list hides, so
/// this reads the file without decoding it.
pub fn verify_shown_frame_count(
    ffprobe_path: &Path,
    output: &Path,
    expected: usize,
) -> Result<usize, String> {
    verify_shown_frame_count_cancellable(ffprobe_path, output, expected, &AtomicBool::new(false))
        .map_err(unwrap_verify_msg)
}

fn verify_shown_frame_count_cancellable(
    ffprobe_path: &Path,
    output: &Path,
    expected: usize,
    cancel: &AtomicBool,
) -> Result<usize, ExportError> {
    let shown = count_video_packets_cancellable(ffprobe_path, output, cancel)
        .map_err(|e| map_index_err(e, Some("could not count the exported frames")))?;
    if shown != expected {
        return Err(ExportError::VerificationFailed(format!(
            "frame count mismatch: expected {expected}, got {shown}"
        )));
    }
    Ok(shown)
}

/// Decode `frames` frames of `output` from `start_us`; any decoder error fails.
pub(crate) fn decode_without_errors(
    ffmpeg_path: &Path,
    output: &Path,
    start_us: i64,
    frames: usize,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    if start_us > 0 {
        joined_seek(&mut cmd, start_us);
    }
    cmd.arg("-i")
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
    clean_decode(&out)
}

/// Fail on any decoder error in the log of a finished FFmpeg run.
pub(crate) fn clean_decode(out: &std::process::Output) -> Result<(), ExportError> {
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Decoder messages carry the codec's log prefix ("[h264 @ 0x...]").
    let decoder_error = stderr.lines().find(|l| {
        ["[h264 @", "[hevc @", "[av1 @", "[libdav1d @"]
            .iter()
            .any(|codec| l.starts_with(codec))
            || l.contains("rror while decoding")
    });
    if !out.status.success() || decoder_error.is_some() {
        return Err(ExportError::VerificationFailed(format!(
            "exported video does not decode cleanly: {}",
            decoder_error.unwrap_or(stderr.trim())
        )));
    }
    Ok(())
}

/// Decode the first `frames` frames of `output`, failing on any decoder error, and return frame 0
/// and frame `join`.
fn decode_head(
    ffmpeg_path: &Path,
    output: &Path,
    join: usize,
    frames: usize,
    cancel: &AtomicBool,
) -> Result<[Vec<u8>; 2], ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
        .arg(safe_input_arg(output))
        .args([
            "-filter_complex",
            &format!(
                "[0:v:0]split[a][b];[a]scale=16:16:flags=fast_bilinear[all];\
                 [b]select=eq(n\\,0)+eq(n\\,{join}),scale={CMP_W}:{CMP_H}:flags=area[two]"
            ),
            "-map",
            "[all]",
            "-frames:v",
            &frames.to_string(),
            "-fps_mode",
            "passthrough",
            "-f",
            "null",
            "-",
            "-map",
            "[two]",
            "-frames:v",
            "2",
            "-fps_mode",
            "passthrough",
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
    clean_decode(&out)?;
    let want = (CMP_W * CMP_H * 3) as usize;
    if out.stdout.len() != want * 2 {
        return Err(ExportError::VerificationFailed(format!(
            "could not decode exported frame {join}"
        )));
    }
    let copied = out.stdout[want..].to_vec();
    let mut first = out.stdout;
    first.truncate(want);
    Ok([first, copied])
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

/// Decode one small picture of the input that `cmd` ends with.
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

/// The source frame at `target_us`, decoded from its keyframe. Exports that are put together in
/// this process compare pictures as they are stored, all others the way they are shown.
pub(crate) fn decode_source_frame(
    ffmpeg_path: &Path,
    source: &Path,
    plan: &ExportPlan,
    keyframe_us: i64,
    target_us: i64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    cmd.args(["-threads", threads_for(target_us - keyframe_us)]);
    if plan.in_process {
        cmd.arg("-noautorotate");
    }
    cmd.args(crate::executor::video_seek_args(
        plan,
        source,
        keyframe_us,
        target_us,
    ));
    run_thumb(cmd, "source frame", cancel)
}

/// A frame close to its keyframe comes no sooner with a thread per core, and these runs share the
/// machine with the export. One deep inside its GOP does.
fn threads_for(offset_us: i64) -> &'static str {
    if offset_us < 300_000 { "2" } else { "0" }
}

/// First exported frame, or the last one (decoding only the end of the file).
fn decode_output_frame(
    ffmpeg_path: &Path,
    output: &Path,
    last: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    let command = || {
        let mut cmd = Command::new(ffmpeg_path);
        cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
        cmd
    };
    if !last {
        let mut cmd = command();
        cmd.args(["-threads", "2", "-i"])
            .arg(safe_input_arg(output));
        return run_thumb(cmd, "first exported frame", cancel);
    }
    let want = (CMP_W * CMP_H * 3) as usize;
    let mut log = String::new();
    // The final frame is nearly always within half a second of the end. Look further back when
    // the last frame is held for longer or the audio runs on past it.
    for tail in ["-0.5", "-3"] {
        let mut cmd = command();
        cmd.args(["-sseof", tail, "-i"]).arg(safe_input_arg(output));
        // Keep every frame of the tail, then the final one from stdout.
        let mut args = rgb_thumb_args().to_vec();
        args.retain(|a| a != "-frames:v" && a != "1");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut out = run_cmd_cancellable(&mut cmd, cancel).map_err(map_cmd_err)?;
        if out.status.success() && out.stdout.len() >= want {
            return Ok(out.stdout.split_off(out.stdout.len() - want));
        }
        log = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    Err(ExportError::VerificationFailed(format!(
        "could not decode last exported frame: {log}"
    )))
}

/// Build `-read_intervals` covering every segment boundary plus the tail for long clips.
fn decoded_size_intervals(plan: &ExportPlan) -> Option<String> {
    // Short clips (<= 300 frames) decode every frame directly in tens of milliseconds.
    if plan.expected_frame_count <= 300 {
        return None;
    }
    let mut intervals = vec!["%+#2".to_string()];
    let mut last_sec = 0.0_f64;
    // Kept parts follow each other in the output whatever was between them in the source.
    let mut out_us = 0;
    for pair in plan.segments.windows(2) {
        out_us += pair[0].end_us - pair[0].start_us;
        let offset_s = (out_us.max(0) as f64) / 1_000_000.0;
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
        spans: Vec::new(),
        hardware_decode: false,
        in_process: false,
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
        spans: Vec::new(),
        hardware_decode: false,
        in_process: false,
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
        verify_output(dummy, dummy, dummy, &plan, &[], &cancel),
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
pub(crate) fn normalized_similarity(a: &[u8], b: &[u8]) -> f64 {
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
