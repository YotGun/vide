use crate::encoders::degrade_encoder;
use crate::planner::{plan_export, plan_export_force_full};
use crate::verify::{
    verify_export_basic_cancellable, verify_export_frames_cancellable,
    verify_shown_frame_count_cancellable,
};
use crossbeam_channel::Sender;
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, ExportPlan, FrameIndex,
    MediaProbeInfo, NATIVE_AUDIO_BITRATE, RequestedExportMode, SegmentKind, TrimSelection,
    VideoStreamInfo,
};
use media_index::safe_input_arg;
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use thiserror::Error;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("refusing to overwrite source file")]
    WouldOverwriteSource,
    #[error("Destination already exists. Choose a new name.")]
    DestinationExists,
    #[error("Size too small. Increase MB, reduce resolution or FPS, or shorten the clip.")]
    TargetTooSmall,
    #[error("ffmpeg/ffprobe binary not found: {0}")]
    MissingTool(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ffmpeg failed (code {code:?}): {stderr}")]
    FfmpegFailed { code: Option<i32>, stderr: String },
    #[error("post-export verification failed: {0}")]
    VerificationFailed(String),
    #[error("export cancelled by user")]
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct ExportProgress {
    pub fraction: f32,
    pub speed: String,
    pub stage: String,
}

#[derive(Debug, Clone)]
pub struct ExportResult {
    pub output_path: PathBuf,
    pub actual_mode: ExportMode,
    pub frame_count: usize,
    pub fallback_note: Option<String>,
}

pub(crate) fn format_us_seconds(us: i64) -> String {
    let us = us.max(0);
    let secs = us / 1_000_000;
    let rem = us % 1_000_000;
    format!("{secs}.{rem:06}")
}

// Stage each attempt in its own directory on the destination volume. This
// also keeps temporary segments, palettes and partial clips out of the playlist.
pub(crate) fn staging_dir(dest: &Path) -> std::io::Result<tempfile::TempDir> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    tempfile::Builder::new().prefix(".vide-").tempdir_in(parent)
}

/// Execute an export transaction with temp-file atomicity, verification, and Native fallback ladder.
#[allow(clippy::too_many_arguments)]
pub fn execute_export(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    if same_path(&selection.source_path, &options.output_path) {
        return Err(ExportError::WouldOverwriteSource);
    }

    if options.output_path.try_exists()? {
        return Err(ExportError::DestinationExists);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let initial_plan = plan_export(
        selection,
        index,
        probe,
        options,
        capabilities,
        encoders,
        available_hw,
    );

    if let RequestedExportMode::Custom(settings) = options.requested_mode {
        return crate::custom::run(
            ffmpeg_path,
            ffprobe_path,
            &selection.source_path,
            &options.output_path,
            &initial_plan,
            index,
            settings,
            progress_tx,
            cancel,
        );
    }

    // Smart render copies the middle from keyframe K1 to keyframe K2. In open-GOP H.264 the
    // keyframe flag also marks non-IDR I-frames whose neighbours reference the previous GOP;
    // copying from there gives an undecodable middle. Go straight to a full encode instead.
    if initial_plan.mode == ExportMode::Smart
        && let Some(k) = smart_open_gop_boundary(
            ffprobe_path,
            &selection.source_path,
            index,
            &initial_plan,
            cancel,
        )?
    {
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        tracing::info!("keyframe {k} is not an IDR frame (open GOP); smart render skipped");
        let full_plan = plan_export_force_full(
            selection,
            index,
            probe,
            options,
            capabilities,
            encoders,
            available_hw,
        );
        let mut res = run_full_resilient(
            ffmpeg_path,
            ffprobe_path,
            &selection.source_path,
            &options.output_path,
            &full_plan,
            encoders,
            progress_tx,
            cancel,
        )?;
        let note = "Open-GOP source: a smart render can't copy from its keyframes, so the clip was fully re-encoded";
        res.fallback_note = Some(match res.fallback_note.take() {
            Some(extra) => format!("{note}. {extra}"),
            None => note.to_string(),
        });
        return Ok(res);
    }

    let result = if initial_plan.mode == ExportMode::Full {
        run_full_resilient(
            ffmpeg_path,
            ffprobe_path,
            &selection.source_path,
            &options.output_path,
            &initial_plan,
            encoders,
            progress_tx,
            cancel,
        )
    } else {
        run_plan_once(
            ffmpeg_path,
            ffprobe_path,
            &selection.source_path,
            &options.output_path,
            &initial_plan,
            progress_tx,
            cancel,
        )
    };

    match result {
        Ok(res) => Ok(res),
        Err(ExportError::Cancelled) => Err(ExportError::Cancelled),
        Err(_) if cancel.load(Ordering::Acquire) => Err(ExportError::Cancelled),
        Err(first_err) => {
            if options.requested_mode == RequestedExportMode::Native
                && matches!(initial_plan.mode, ExportMode::Copy | ExportMode::Smart)
            {
                tracing::warn!(
                    "Native {:?} failed ({first_err}); falling back to a full constant-quality encode",
                    initial_plan.mode
                );
                let full_plan = plan_export_force_full(
                    selection,
                    index,
                    probe,
                    options,
                    capabilities,
                    encoders,
                    available_hw,
                );
                let mut res = run_full_resilient(
                    ffmpeg_path,
                    ffprobe_path,
                    &selection.source_path,
                    &options.output_path,
                    &full_plan,
                    encoders,
                    progress_tx,
                    cancel,
                )?;
                let encoder_note = res.fallback_note.take();
                res.fallback_note = Some(match encoder_note {
                    Some(extra) => format!(
                        "Fell back from {:?} to a full encode ({first_err}). {extra}",
                        initial_plan.mode
                    ),
                    None => format!(
                        "Fell back from {:?} to a full encode ({first_err})",
                        initial_plan.mode
                    ),
                });
                Ok(res)
            } else {
                Err(first_err)
            }
        }
    }
}

/// The first keyframe bounding the smart render's copied middle that is not an IDR frame, if
/// any. Only H.264 is smart-rendered; unknown answers (unreadable packet) return `None` and the
/// frame check after the export stays the safety net.
fn smart_open_gop_boundary(
    ffprobe: &Path,
    source: &Path,
    index: &FrameIndex,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<Option<usize>, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let is_h264 = plan
        .probe
        .as_ref()
        .and_then(|p| p.video.as_ref())
        .is_some_and(|v| v.codec_name == "h264");
    if !is_h264 {
        return Ok(None);
    }
    let Some(copy) = plan.segments.iter().find(|s| s.kind == SegmentKind::Copy) else {
        return Ok(None);
    };
    let mut bounds = vec![copy.start_frame];
    if copy.end_frame_exclusive < index.len() {
        bounds.push(copy.end_frame_exclusive);
    }
    for k in bounds {
        if h264_packet_is_idr(ffprobe, source, index, k, cancel)? == Some(false) {
            return Ok(Some(k));
        }
    }
    Ok(None)
}

/// Whether the packet of frame `k` holds an IDR slice (NAL type 5), from its bytes.
/// Reads two seconds of packets ending at the frame (seeks in MPEG-TS are inexact).
fn h264_packet_is_idr(
    ffprobe: &Path,
    source: &Path,
    index: &FrameIndex,
    k: usize,
    cancel: &AtomicBool,
) -> Result<Option<bool>, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let Some(entry) = index.get(k) else {
        return Ok(None);
    };
    let tb = index.time_base;
    if tb.den == 0 {
        return Ok(None);
    }
    let secs = entry.pts as f64 * tb.num as f64 / tb.den as f64;
    let mut cmd = Command::new(ffprobe);
    cmd.args(["-v", "error", "-select_streams", "v:0", "-read_intervals"])
        .arg(format!("{:.6}%{:.6}", (secs - 2.0).max(0.0), secs + 0.05))
        .args([
            "-show_entries",
            "packet=pts,data",
            "-show_data",
            "-of",
            "json",
            "-i",
        ])
        .arg(safe_input_arg(source))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = match run_cmd_cancellable(&mut cmd, cancel) {
        Ok(out) => out,
        Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
        Err(_) => return Ok(None),
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return Ok(None);
    };
    let Some(packet) = json
        .get("packets")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("pts").and_then(|v| v.as_i64()) == Some(entry.pts))
        })
    else {
        return Ok(None);
    };
    let Some(data) = packet.get("data").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    let bytes = hexdump_bytes(data);
    let Some(types) = h264_nal_types(&bytes) else {
        return Ok(None);
    };
    if types.contains(&5) {
        Ok(Some(true))
    } else if types.contains(&1) {
        Ok(Some(false))
    } else {
        Ok(None)
    }
}

/// ffprobe's `-show_data` hexdump ("00000000: 0000 0001 0910 ...  ascii") back to bytes.
fn hexdump_bytes(dump: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in dump.lines() {
        let Some((_, rest)) = line.split_once(": ") else {
            continue;
        };
        // Eight groups of four hex digits, then two spaces and the ASCII column.
        let hex: String = rest
            .chars()
            .take(39)
            .filter(|c| c.is_ascii_hexdigit())
            .collect();
        for pair in hex.as_bytes().chunks(2) {
            if let Ok(s) = std::str::from_utf8(pair)
                && let Ok(b) = u8::from_str_radix(s, 16)
            {
                out.push(b);
            }
        }
    }
    out
}

/// NAL unit types in one H.264 packet: Annex B start codes (MPEG-TS) or 4-byte length
/// prefixes (MP4, Matroska). `None` if neither parses cleanly.
fn h264_nal_types(b: &[u8]) -> Option<Vec<u8>> {
    let mut types = Vec::new();
    if b.starts_with(&[0, 0, 1]) || b.starts_with(&[0, 0, 0, 1]) {
        let mut i = 0;
        while i + 3 < b.len() {
            if b[i..i + 3] == [0, 0, 1] {
                types.push(b[i + 3] & 0x1f);
                i += 3;
            } else {
                i += 1;
            }
        }
    } else {
        let mut i = 0;
        while i + 4 < b.len() {
            let n = u32::from_be_bytes(b[i..i + 4].try_into().ok()?) as usize;
            if n == 0 || i + 4 + n > b.len() {
                return None;
            }
            types.push(b[i + 4] & 0x1f);
            i += 4 + n;
        }
        if i != b.len() {
            return None;
        }
    }
    (!types.is_empty()).then_some(types)
}

/// Run a full re-encode, stepping AMF QVBR → CQP and any hardware encoder → software
/// when FFmpeg rejects the selected encoder. Frame selection stays on the same plan.
#[allow(clippy::too_many_arguments)]
fn run_full_resilient(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    encoders: &EncoderProfileTable,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let mut current = plan.clone();
    let original = current.video_encoder.clone();
    for _ in 0..4 {
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        match run_plan_once(
            ffmpeg_path,
            ffprobe_path,
            input,
            dest,
            &current,
            progress_tx,
            cancel,
        ) {
            Ok(mut res) => {
                if current.video_encoder != original
                    && let (Some(from), Some(to)) =
                        (original.as_deref(), current.video_encoder.as_deref())
                {
                    let note = format!("Encoder {from} failed; used {to}");
                    res.fallback_note = Some(match res.fallback_note.take() {
                        Some(prev) => format!("{prev}. {note}"),
                        None => note,
                    });
                }
                return Ok(res);
            }
            Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
            Err(_) if cancel.load(Ordering::Acquire) => return Err(ExportError::Cancelled),
            Err(err) => {
                let failed = current.video_encoder.clone().unwrap_or_default();
                match degrade_encoder(encoders, &failed, &current.encoder_args) {
                    Some((enc, args)) => {
                        tracing::warn!("encoder {failed} failed ({err}); retrying with {enc}");
                        current.video_encoder = Some(enc);
                        current.encoder_args = args;
                    }
                    None => return Err(err),
                }
            }
        }
    }
    Err(ExportError::FfmpegFailed {
        code: None,
        stderr: "encoder fallback exhausted".into(),
    })
}

fn run_plan_once(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let work = staging_dir(dest)?;
    let tmp_out = work.path().join(format!("clip.{}", plan.container));

    let run = |extras: bool| match plan.mode {
        ExportMode::Copy => run_copy_export(
            ffmpeg_path,
            input,
            &tmp_out,
            plan,
            extras,
            progress_tx,
            cancel,
        ),
        ExportMode::Full => run_full_export(
            ffmpeg_path,
            input,
            &tmp_out,
            plan,
            extras,
            progress_tx,
            cancel,
        ),
        ExportMode::Smart => run_smart_inner(
            ffmpeg_path,
            input,
            work.path(),
            &tmp_out,
            plan,
            extras,
            progress_tx,
            cancel,
        ),
        ExportMode::Gif => run_gif_export(ffmpeg_path, input, &tmp_out, plan, progress_tx, cancel),
    };

    // Subtitle / data tracks are kept when the container accepts them. Some (e.g. proprietary
    // metadata tracks) are rejected by the muxer: retry the same mode without them rather than
    // falling back to a lossy re-encode.
    let has_extras = plan.mode != ExportMode::Gif && !extra_stream_args(plan, 0).is_empty();
    let mut note = None;
    let mut run_res = run(has_extras);
    if has_extras
        && !cancel.load(Ordering::Acquire)
        && matches!(run_res, Err(ExportError::FfmpegFailed { .. }))
    {
        let _ = std::fs::remove_file(&tmp_out);
        tracing::warn!("export with subtitle/data tracks failed; retrying without them");
        run_res = run(false);
        note = Some("Subtitle or data tracks could not be kept in this container".to_string());
    }

    if let Err(e) = run_res {
        let _ = std::fs::remove_file(&tmp_out);
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        return Err(e);
    }

    if cancel.load(Ordering::Acquire) {
        let _ = std::fs::remove_file(&tmp_out);
        return Err(ExportError::Cancelled);
    }

    if let Some(tx) = progress_tx {
        let _ = tx.try_send(ExportProgress {
            fraction: 0.98,
            speed: String::new(),
            stage: "Verifying...".into(),
        });
    }

    // Verify temp output before atomic rename (every check polls `cancel` promptly)
    let actual_frames = if plan.mode == ExportMode::Gif {
        let meta = std::fs::metadata(&tmp_out)
            .map_err(|e| ExportError::VerificationFailed(e.to_string()))?;
        if meta.len() < 32 {
            let _ = std::fs::remove_file(&tmp_out);
            return Err(ExportError::VerificationFailed("GIF file is empty".into()));
        }
        plan.expected_frame_count
    } else {
        let strict =
            matches!(plan.mode, ExportMode::Copy | ExportMode::Smart) && plan.edit_list.is_none();
        let verify_res = verify_export_basic_cancellable(
            ffprobe_path,
            &tmp_out,
            plan.expected_frame_count,
            plan.expected_duration_us,
            strict,
            cancel,
        )
        .and_then(|n| match plan.edit_list {
            Some(_) => verify_shown_frame_count_cancellable(
                ffprobe_path,
                &tmp_out,
                plan.expected_frame_count,
                cancel,
            ),
            None => Ok(n),
        })
        .and_then(|n| {
            verify_export_frames_cancellable(
                ffmpeg_path,
                ffprobe_path,
                input,
                &tmp_out,
                plan,
                cancel,
            )
            .map(|_| n)
        });
        match verify_res {
            Ok(n) => n,
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_out);
                if cancel.load(Ordering::Acquire) {
                    return Err(ExportError::Cancelled);
                }
                return Err(err);
            }
        }
    };

    publish_export(&tmp_out, dest, cancel)?;

    if let Some(tx) = progress_tx {
        let _ = tx.try_send(ExportProgress {
            fraction: 1.0,
            speed: String::new(),
            stage: "Done".into(),
        });
    }

    Ok(ExportResult {
        output_path: dest.to_path_buf(),
        actual_mode: plan.mode,
        frame_count: actual_frames,
        fallback_note: note,
    })
}

// Publish the verified bytes without replacing a file created while encoding.
pub(crate) fn publish_export(
    tmp: &Path,
    dest: &Path,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let file = tempfile::TempPath::try_from_path(tmp)?;
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    file.persist_noclobber(dest).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            ExportError::DestinationExists
        } else {
            ExportError::Io(e.error)
        }
    })
}

fn run_gif_export(
    ffmpeg_path: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let seg = &plan.segments[0];
    let gif = &plan.gif;
    let palette = tmp_out.with_extension("palette.png");
    let pre = gif_preprocess(gif);

    if let Some(tx) = progress_tx {
        let _ = tx.try_send(ExportProgress {
            fraction: 0.02,
            speed: String::new(),
            stage: "Building palette...".into(),
        });
    }

    let pass1 = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-ss".into(),
        input_seek_arg(plan, seg.keyframe_seek_us.min(seg.seek_us)),
        "-i".into(),
        safe_input_arg(input),
        // Decode from the GOP keyframe and drop up to the IN frame (see ExportSegment).
        "-ss".into(),
        format_us_seconds(seg.seek_us - seg.keyframe_seek_us.min(seg.seek_us)).into(),
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-an".into(),
        "-sn".into(),
        "-vf".into(),
        format!(
            "{pre},palettegen=max_colors={colors}:stats_mode=diff",
            colors = gif.max_colors.clamp(8, 256)
        )
        .into(),
        palette.as_os_str().to_os_string(),
    ];
    let pass1_result = spawn_ffmpeg_with_progress(
        ffmpeg_path,
        &pass1,
        plan.expected_duration_us.max(1),
        0.02,
        0.4,
        "Building palette...",
        progress_tx,
        cancel,
    );
    if let Err(err) = pass1_result {
        let _ = std::fs::remove_file(&palette);
        return Err(err);
    }
    if cancel.load(Ordering::Acquire) {
        let _ = std::fs::remove_file(&palette);
        return Err(ExportError::Cancelled);
    }

    let pass2 = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-ss".into(),
        input_seek_arg(plan, seg.keyframe_seek_us.min(seg.seek_us)),
        "-i".into(),
        safe_input_arg(input),
        // Decode from the GOP keyframe and drop up to the IN frame (see ExportSegment).
        "-ss".into(),
        format_us_seconds(seg.seek_us - seg.keyframe_seek_us.min(seg.seek_us)).into(),
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-i".into(),
        palette.as_os_str().to_os_string(),
        "-an".into(),
        "-sn".into(),
        "-filter_complex".into(),
        format!(
            "[0:v]{pre}[x];[x][1:v]paletteuse=dither={dither}",
            dither = gif.dither.ffmpeg_arg()
        )
        .into(),
        "-loop".into(),
        (if gif.loop_forever { "0" } else { "-1" }).into(),
        "-f".into(),
        "gif".into(),
        tmp_out.as_os_str().to_os_string(),
    ];
    let pass2_result = spawn_ffmpeg_with_progress(
        ffmpeg_path,
        &pass2,
        plan.expected_duration_us.max(1),
        0.4,
        0.96,
        "Writing GIF...",
        progress_tx,
        cancel,
    );
    let _ = std::fs::remove_file(&palette);
    pass2_result
}

fn gif_preprocess(gif: &media_core::GifSettings) -> String {
    let scale = match gif.max_width {
        Some(w) => format!(",scale='min(iw,{w})':-1:flags=lanczos"),
        None => String::new(),
    };
    format!("fps={}{scale}", gif.fps.clamp(1, 50))
}

fn run_copy_export(
    ffmpeg_path: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    extras: bool,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let seg = &plan.segments[0];
    let frame_count = seg.end_frame_exclusive.saturating_sub(seg.start_frame);
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-ss".into(),
        input_seek_arg(plan, seg.seek_us + copy_seek_shift_us(plan)),
        "-i".into(),
        safe_input_arg(input),
        "-t".into(),
        // Output time counts from the requested `-ss`, so the shift comes off the duration.
        format_us_seconds((seg.duration_us - copy_seek_shift_us(plan)).max(1)).into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
        "-frames:v".into(),
        frame_count.to_string().into(),
        "-c".into(),
        "copy".into(),
    ];
    if plan.edit_list.is_none() {
        args.push("-avoid_negative_ts".into());
        args.push("make_zero".into());
    }
    // (With an edit list, MP4 keeps the B-frame delay in one edit per track instead of adding
    // an empty edit, and that single edit is narrowed afterwards.)
    if extras {
        args.extend(extra_stream_args(plan, 0));
    }
    if plan.container == "mp4" || plan.container == "m4v" || plan.container == "mov" {
        args.push("-movflags".into());
        args.push("+faststart".into());
        if plan.edit_list.is_some() {
            // Always write an edit list, so there is one to narrow afterwards.
            args.push("-use_editlist".into());
            args.push("1".into());
        }
    }
    args.push(tmp_out.as_os_str().to_os_string());

    spawn_ffmpeg_with_progress(
        ffmpeg_path,
        &args,
        seg.duration_us.max(1),
        0.0,
        0.96,
        "Copying streams...",
        progress_tx,
        cancel,
    )?;
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    if let Some((skip, count)) = plan.edit_list {
        media_index::mp4::trim_with_edit_list(tmp_out, skip, count).map_err(|e| {
            ExportError::VerificationFailed(format!("could not write the edit list: {e}"))
        })?;
    }
    Ok(())
}

fn run_full_export(
    ffmpeg_path: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    extras: bool,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let seg = &plan.segments[0];
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let enc = plan.video_encoder.as_deref().unwrap_or("libx264");
    let frame_count = seg.end_frame_exclusive.saturating_sub(seg.start_frame);

    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-ss".into(),
        input_seek_arg(plan, seg.keyframe_seek_us.min(seg.seek_us)),
        "-i".into(),
        safe_input_arg(input),
        // Decode from the GOP keyframe and drop up to the IN frame (see ExportSegment).
        "-ss".into(),
        format_us_seconds(seg.seek_us - seg.keyframe_seek_us.min(seg.seek_us)).into(),
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
    ];

    args.push("-fps_mode".into());
    args.push("passthrough".into());
    args.push("-frames:v".into());
    args.push(frame_count.to_string().into());

    args.push("-c:v".into());
    args.push(enc.into());
    for a in &plan.encoder_args {
        args.push(a.into());
    }
    if (enc.contains("hevc") || enc.contains("265"))
        && (plan.container == "mp4" || plan.container == "m4v" || plan.container == "mov")
    {
        args.push("-tag:v".into());
        args.push("hvc1".into());
    }
    if let Some(v) = plan.probe.as_ref().and_then(|p| p.video.as_ref()) {
        push_color_and_pixfmt_args(&mut args, v, false);
        push_hdr_args(&mut args, enc, v);
    }

    if plan.container == "webm" {
        args.push("-c:a".into());
        args.push("libopus".into());
        args.push("-b:a".into());
        args.push(NATIVE_AUDIO_BITRATE.into());
    } else {
        args.push("-c:a".into());
        args.push("copy".into());
    }
    if extras {
        args.extend(extra_stream_args(plan, 0));
    }
    push_drop_prior_args(&mut args, &plan.container);
    if plan.container == "mp4" || plan.container == "m4v" || plan.container == "mov" {
        args.push("-movflags".into());
        args.push("+faststart".into());
    }
    args.push(tmp_out.as_os_str().to_os_string());

    spawn_ffmpeg_with_progress(
        ffmpeg_path,
        &args,
        plan.expected_duration_us.max(1),
        0.0,
        0.96,
        &format!("Encoding ({enc})..."),
        progress_tx,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_smart_inner(
    ffmpeg_path: &Path,
    input: &Path,
    work_dir: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    extras: bool,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let enc = plan.video_encoder.as_deref().unwrap_or("libx264");
    let vinfo = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    let bsf = match vinfo.map(|v| v.codec_name.as_str()) {
        Some("hevc") => Some("hevc_mp4toannexb"),
        _ => Some("h264_mp4toannexb"),
    };

    let total_segs = plan.segments.len().max(1) as f32;
    let seg_files: Vec<PathBuf> = (0..plan.segments.len())
        .map(|idx| work_dir.join(format!("seg_{idx}.ts")))
        .collect();

    if let Some(tx) = progress_tx {
        let _ = tx.try_send(ExportProgress {
            fraction: 0.08,
            speed: String::new(),
            stage: format!("Smart rendering {} segments...", plan.segments.len()),
        });
    }

    // Run head, middle (lossless copy), and tail segments IN PARALLEL to slash Smart Render wall time!
    let seg_results: Vec<Result<(), ExportError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = plan
            .segments
            .iter()
            .enumerate()
            .map(|(idx, seg)| {
                let seg_path = seg_files[idx].clone();
                scope.spawn(move || {
                    if cancel.load(Ordering::Acquire) {
                        return Err(ExportError::Cancelled);
                    }
                    let report_tx = if seg.kind == SegmentKind::Copy || plan.segments.len() == 1 {
                        progress_tx
                    } else {
                        None
                    };
                    match seg.kind {
                        SegmentKind::Reencode => {
                            let count = seg.end_frame_exclusive.saturating_sub(seg.start_frame);
                            let mut args: Vec<OsString> = vec![
                                "-hide_banner".into(),
                                "-nostdin".into(),
                                "-y".into(),
                                "-progress".into(),
                                "pipe:1".into(),
                                // Encode the frames as stored, like the copied middle; the
                                // display rotation is restored once on the final mux.
                                "-noautorotate".into(),
                            ];
                            args.extend(video_seek_args(
                                plan,
                                input,
                                seg.keyframe_seek_us.min(seg.seek_us),
                                seg.seek_us,
                            ));
                            args.extend([
                                OsString::from("-an"),
                                "-sn".into(),
                                "-map".into(),
                                "0:v:0".into(),
                                "-fps_mode".into(),
                                "passthrough".into(),
                                "-frames:v".into(),
                                count.to_string().into(),
                                "-c:v".into(),
                                enc.into(),
                            ]);
                            for a in &plan.encoder_args {
                                args.push(a.into());
                            }
                            if let Some(v) = vinfo {
                                push_color_and_pixfmt_args(&mut args, v, true);
                            }
                            args.push("-f".into());
                            args.push("mpegts".into());
                            args.push(seg_path.as_os_str().to_os_string());

                            spawn_ffmpeg_with_progress(
                                ffmpeg_path,
                                &args,
                                seg.duration_us.max(1),
                                0.05,
                                0.75,
                                "Smart rendering ends...",
                                report_tx,
                                cancel,
                            )
                        }
                        SegmentKind::Copy => {
                            let count = seg.end_frame_exclusive.saturating_sub(seg.start_frame);
                            let mut args: Vec<OsString> = vec![
                                "-hide_banner".into(),
                                "-nostdin".into(),
                                "-y".into(),
                                "-progress".into(),
                                "pipe:1".into(),
                                "-ss".into(),
                                input_seek_arg(plan, seg.seek_us + copy_seek_shift_us(plan)),
                                "-i".into(),
                                safe_input_arg(input),
                                // This segment is video-only. Limit by packet count alone:
                                // a time limit can truncate TS with a nonzero start timestamp.
                                "-an".into(),
                                "-sn".into(),
                                "-map".into(),
                                "0:v:0".into(),
                                "-frames:v".into(),
                                count.to_string().into(),
                                "-c:v".into(),
                                "copy".into(),
                            ];
                            if let Some(b) = bsf {
                                args.push("-bsf:v".into());
                                args.push(b.into());
                            }
                            args.push("-f".into());
                            args.push("mpegts".into());
                            args.push(seg_path.as_os_str().to_os_string());

                            spawn_ffmpeg_with_progress(
                                ffmpeg_path,
                                &args,
                                seg.duration_us.max(1),
                                0.05,
                                0.78,
                                "Smart rendering...",
                                report_tx,
                                cancel,
                            )
                        }
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| {
                    Err(ExportError::VerificationFailed(
                        "segment worker panicked".into(),
                    ))
                })
            })
            .collect()
    });
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    for res in seg_results {
        res?;
    }

    let concat_list = work_dir.join("concat.txt");
    let mut list_text = String::new();
    for p in &seg_files {
        let s = p
            .to_string_lossy()
            .replace('\\', "/")
            .replace('\'', "'\\''");
        list_text.push_str(&format!("file '{s}'\n"));
    }
    std::fs::write(&concat_list, list_text)?;

    let full_start_us = plan.segments.first().map(|s| s.start_us).unwrap_or(0);
    let full_end_us = plan.segments.last().map(|s| s.end_us).unwrap_or(0);
    let full_dur_us = (full_end_us - full_start_us).max(1);

    let has_audio = plan
        .probe
        .as_ref()
        .is_none_or(|p| !p.audio_streams.is_empty());
    let rotation = vinfo.map(|v| v.rotation).unwrap_or(0);
    let p_start = total_segs / (total_segs + 1.0);

    // FFmpeg 7+ takes `-display_rotation` on the input; older builds only know the
    // `rotate` stream tag (clockwise, the opposite sign of the display matrix).
    let mux = |legacy_rotate: bool| {
        let args = smart_mux_args(
            &concat_list,
            input,
            tmp_out,
            plan,
            full_start_us,
            full_dur_us,
            has_audio,
            extras,
            rotation,
            legacy_rotate,
        );
        spawn_ffmpeg_with_progress(
            ffmpeg_path,
            &args,
            full_dur_us,
            p_start,
            0.96,
            "Joining & muxing...",
            progress_tx,
            cancel,
        )
    };
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    match mux(false) {
        Err(ExportError::FfmpegFailed { stderr, .. })
            if !cancel.load(Ordering::Acquire)
                && rotation != 0
                && stderr.contains("display_rotation") =>
        {
            mux(true)
        }
        Err(_) if cancel.load(Ordering::Acquire) => Err(ExportError::Cancelled),
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
fn smart_mux_args(
    concat_list: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    full_start_us: i64,
    full_dur_us: i64,
    has_audio: bool,
    extras: bool,
    rotation: i32,
    legacy_rotate: bool,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
    ];
    if rotation != 0 && !legacy_rotate {
        args.push("-display_rotation:v:0".into());
        args.push(rotation.to_string().into());
    }
    args.extend::<[OsString; 7]>([
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        concat_list.as_os_str().to_os_string(),
        // The source, trimmed to the clip: audio, subtitles, metadata and chapters.
        "-ss".into(),
    ]);
    args.extend::<[OsString; 5]>([
        input_seek_arg(plan, full_start_us),
        "-t".into(),
        format_us_seconds(full_dur_us).into(),
        "-i".into(),
        safe_input_arg(input),
    ]);
    args.extend::<[OsString; 8]>([
        "-map".into(),
        "0:v:0".into(),
        "-map_metadata".into(),
        "1".into(),
        "-map_chapters".into(),
        "1".into(),
        "-c:v".into(),
        "copy".into(),
    ]);
    if rotation != 0 && legacy_rotate {
        args.push("-metadata:s:v:0".into());
        args.push(format!("rotate={}", (-rotation).rem_euclid(360)).into());
    }
    if has_audio {
        args.push("-map".into());
        args.push("1:a?".into());
        if plan.container != "webm" {
            args.push("-c:a".into());
            args.push("copy".into());
        } else {
            // WebM cannot carry the usual AAC recording. Opus has no CRF;
            // its quality mode is a bitrate target.
            args.push("-c:a".into());
            args.push("libopus".into());
            args.push("-b:a".into());
            args.push(NATIVE_AUDIO_BITRATE.into());
        }
    }
    if extras {
        args.extend(extra_stream_args(plan, 1));
    }
    push_drop_prior_args(&mut args, &plan.container);
    if plan.container == "mp4" || plan.container == "m4v" || plan.container == "mov" {
        args.push("-movflags".into());
        args.push("+faststart".into());
    }
    args.push(tmp_out.as_os_str().to_os_string());
    args
}

/// Codec to write a source subtitle stream with in `container`, or `None` to drop it.
/// Text formats are converted between each other (no loss of the text); bitmap formats
/// are only kept where the container supports them as-is.
pub fn subtitle_codec_for(container: &str, codec: &str) -> Option<&'static str> {
    let text = matches!(
        codec,
        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "mov_text" | "text"
    );
    match container {
        "mkv" => match codec {
            "mov_text" => Some("srt"),
            "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" => Some("copy"),
            _ if text => Some("copy"),
            _ => None,
        },
        "mp4" | "m4v" | "mov" => match codec {
            "mov_text" => Some("copy"),
            _ if text => Some("mov_text"),
            _ => None,
        },
        "webm" => match codec {
            "webvtt" => Some("copy"),
            _ if text => Some("webvtt"),
            _ => None,
        },
        "ts" => match codec {
            "dvb_subtitle" | "dvb_teletext" => Some("copy"),
            _ => None,
        },
        _ => None,
    }
}

/// `-map` / `-c:s:N` / `-c:d` arguments for the subtitle and data streams the output keeps.
/// `input` is the FFmpeg input index of the source file.
fn extra_stream_args(plan: &ExportPlan, input: usize) -> Vec<OsString> {
    let Some(probe) = plan.probe.as_ref() else {
        return Vec::new();
    };
    let mut args: Vec<OsString> = Vec::new();
    let mut out_sub = 0;
    for s in &probe.subtitle_streams {
        if let Some(codec) = subtitle_codec_for(&plan.container, &s.codec_name) {
            args.push("-map".into());
            args.push(format!("{input}:{}", s.index).into());
            args.push(format!("-c:s:{out_sub}").into());
            args.push(codec.into());
            out_sub += 1;
        }
    }
    // Telemetry / metadata tracks (GoPro GPMF, camera metadata) only survive MOV-family remuxes.
    // Timecode tracks are rebuilt by the muxer from the copied `timecode` tag instead.
    let mov_family = |c: &str| matches!(c, "mp4" | "m4v" | "mov");
    let source_mov = probe.format_name.contains("mov") || probe.format_name.contains("mp4");
    if mov_family(&plan.container) && source_mov {
        let mut any = false;
        for d in probe.data_streams.iter().filter(|d| d.codec_tag != "tmcd") {
            args.push("-map".into());
            args.push(format!("{input}:{}", d.index).into());
            any = true;
        }
        if any {
            args.push("-c:d".into());
            args.push("copy".into());
            args.push("-copy_unknown".into());
        }
    }
    args
}

/// HDR10 static metadata for x265, so PQ re-encodes stay HDR10 rather than untagged PQ.
fn push_hdr_args(args: &mut Vec<OsString>, encoder: &str, v: &VideoStreamInfo) {
    if encoder != "libx265" || v.color_transfer.as_deref() != Some("smpte2084") {
        return;
    }
    let mut params = vec!["hdr10=1".to_string(), "repeat-headers=1".to_string()];
    if let Some(hdr) = &v.hdr10 {
        if let Some(md) = &hdr.master_display {
            params.push(format!("master-display={md}"));
        }
        if let Some(cll) = &hdr.max_cll {
            params.push(format!("max-cll={cll}"));
        }
    }
    args.push("-x265-params".into());
    args.push(params.join(":").into());
}

/// Input `-ss` value for a raw stream timestamp (the frame index's PTS).
///
/// `-ss` counts from the file's start time; `-seek_timestamp 1` was meant to take raw PTS, but
/// FFmpeg (checked with 9.1) still trims decoded frames against start-relative time, so every
/// re-encode of a file that starts after 0 (MPEG-TS starts at 1.4 s) began that much late.
fn input_seek_arg(plan: &ExportPlan, raw_us: i64) -> OsString {
    let origin = plan
        .probe
        .as_ref()
        .and_then(|p| p.start_time_us)
        .unwrap_or(0);
    format_us_seconds((raw_us - origin).max(0)).into()
}

/// Seek for video-only decoding. When audio is unmapped, FFmpeg 6 can rebase MPEG-TS
/// against the video stream instead of the container. Keep raw timestamps for the output
/// seek in that case. The input seek is always relative to the container start.
pub(crate) fn video_seek_args(
    plan: &ExportPlan,
    input: &Path,
    keyframe_us: i64,
    target_us: i64,
) -> Vec<OsString> {
    let mut args = Vec::new();
    let offset = if plan
        .probe
        .as_ref()
        .is_some_and(|p| p.format_name == "mpegts")
    {
        args.push("-copyts".into());
        target_us
    } else {
        target_us - keyframe_us
    };
    args.extend([
        "-ss".into(),
        input_seek_arg(plan, keyframe_us),
        "-i".into(),
        safe_input_arg(input),
        "-ss".into(),
        format_us_seconds(offset).into(),
    ]);
    args
}

/// FFmpeg's CLI moves an input `-ss` back by 3/23 s for demuxers that seek by DTS when a stream has B-frame delay, so a stream copy aimed at a keyframe lands one
/// GOP early (fftools `ffmpeg_demux.c`, "dts_heuristic"). Aim that much later to land on it.
/// Audio still starts where the demuxer lands, as for MP4 sources.
pub fn copy_seek_shift_us(plan: &ExportPlan) -> i64 {
    const DTS_HEURISTIC_US: i64 = 3 * 1_000_000 / 23 + 1;
    let Some(probe) = plan.probe.as_ref() else {
        return 0;
    };
    // Verified for Matroska/WebM. MPEG-TS lands on the right keyframe without the shift, and
    // the post-export frame check catches any other demuxer that misses.
    let matroska = probe
        .format_name
        .split(',')
        .any(|f| f == "matroska" || f == "webm");
    let delayed = probe.video.as_ref().is_some_and(|v| v.has_b_frames > 0);
    if matroska && delayed {
        DTS_HEURISTIC_US
    } else {
        0
    }
}

/// Drop copied packets that start before the IN point. FFmpeg otherwise keeps copied audio from
/// the keyframe the demuxer lands on (up to a GOP before IN): MP4 hides it behind an edit list,
/// other muxers shift the whole timeline so the video starts late. A subtitle cue already on
/// screen at IN has the same effect outside MP4, so there it is dropped too.
fn push_drop_prior_args(args: &mut Vec<OsString>, container: &str) {
    let mov_family = matches!(container, "mp4" | "m4v" | "mov");
    args.push(
        if mov_family {
            "-copypriorss:a"
        } else {
            "-copypriorss"
        }
        .into(),
    );
    args.push("0".into());
}

fn push_color_and_pixfmt_args(args: &mut Vec<OsString>, v: &VideoStreamInfo, strict_profile: bool) {
    if let Some(pf) = &v.pix_fmt {
        args.push("-pix_fmt".into());
        args.push(pf.into());
    }
    if strict_profile
        && v.codec_name == "h264"
        && let Some(prof) = &v.profile
    {
        let mapped = match prof.to_ascii_lowercase().as_str() {
            "baseline" | "constrained baseline" => Some("baseline"),
            "main" => Some("main"),
            "high" => Some("high"),
            "high 10" => Some("high10"),
            _ => None,
        };
        if let Some(p) = mapped {
            args.push("-profile:v".into());
            args.push(p.into());
        }
    }
    if let Some(cp) = &v.color_primaries
        && cp != "unknown"
    {
        args.push("-color_primaries".into());
        args.push(cp.into());
    }
    if let Some(ct) = &v.color_transfer
        && ct != "unknown"
    {
        args.push("-color_trc".into());
        args.push(ct.into());
    }
    if let Some(cs) = &v.color_space
        && cs != "unknown"
    {
        args.push("-colorspace".into());
        args.push(cs.into());
    }
    // Full-range ("pc") sources would otherwise be re-encoded as limited range and look washed out.
    if let Some(cr) = &v.color_range
        && (cr == "tv" || cr == "pc")
    {
        args.push("-color_range".into());
        args.push(cr.into());
    }
}

/// Spawn a subprocess and wait for its output while polling `cancel` every 20 ms.
/// Kills and reaps the child immediately on cancellation so post-export probes and
/// verification steps can never hang at 99%.
pub(crate) fn run_cmd_cancellable(
    cmd: &mut Command,
    cancel: &AtomicBool,
) -> Result<std::process::Output, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn()?;
    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut out, &mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = std::io::Read::read(&mut err, &mut chunk) {
                if n == 0 {
                    break;
                }
                if buf.len() < 256 * 1024 {
                    let take = n.min(256 * 1024 - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            buf
        })
    });
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExportError::Cancelled);
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_ffmpeg_with_progress(
    ffmpeg_path: &Path,
    args: &[OsString],
    total_us: i64,
    progress_start: f32,
    progress_end: f32,
    stage: &str,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let mut cmd = Command::new(ffmpeg_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if buf.len() < 32 * 1024 {
                buf.push_str(&line);
            }
            line.clear();
        }
        buf
    });

    // FFmpeg may take seconds to emit its first progress line. Drain stdout
    // independently so cancellation is also responsive during seeks and stalls.
    let (lines_tx, lines_rx) = crossbeam_channel::bounded(32);
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut current_speed = String::new();

    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExportError::Cancelled);
        }
        let line = match lines_rx.recv_timeout(std::time::Duration::from_millis(25)) {
            Ok(Ok(line)) => line,
            Ok(Err(e)) => {
                let _ = child.kill();
                let _ = child.wait();
                if cancel.load(Ordering::Acquire) {
                    return Err(ExportError::Cancelled);
                }
                return Err(e.into());
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("speed=") {
            current_speed = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("out_time_us=")
            && let Ok(out_us) = v.trim().parse::<i64>()
        {
            let local = (out_us as f32 / total_us.max(1) as f32).clamp(0.0, 1.0);
            let frac = progress_start + local * (progress_end - progress_start);
            if let Some(tx) = progress_tx {
                let _ = tx.try_send(ExportProgress {
                    fraction: frac,
                    speed: current_speed.clone(),
                    stage: stage.to_string(),
                });
            }
        }
    }

    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExportError::Cancelled);
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        return Err(ExportError::FfmpegFailed {
            code: status.code(),
            stderr: stderr_text.trim().to_string(),
        });
    }
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_never_overwrites_an_existing_file() {
        let dir = std::env::temp_dir().join(format!("vide_publish_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let dest = dir.join("clip.mp4");
        let tmp = dir.join("temporary.mp4");
        std::fs::write(&dest, b"previous").unwrap();
        let cancel = AtomicBool::new(false);
        assert!(publish_export(&tmp, &dest, &cancel).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"previous");
        std::fs::write(&tmp, b"cancelled").unwrap();
        assert!(matches!(
            publish_export(&tmp, &dest, &AtomicBool::new(true)),
            Err(ExportError::Cancelled)
        ));
        assert!(!tmp.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"previous");
        std::fs::write(&tmp, b"verified").unwrap();
        assert!(publish_export(&tmp, &dest, &cancel).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"previous");
        std::fs::remove_file(&dest).unwrap();
        std::fs::write(&tmp, b"verified").unwrap();
        publish_export(&tmp, &dest, &cancel).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"verified");
        std::fs::remove_file(dest).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    use media_core::{Hdr10Metadata, Rational};

    fn hdr_video() -> VideoStreamInfo {
        VideoStreamInfo {
            index: 0,
            codec_name: "hevc".into(),
            profile: Some("Main 10".into()),
            level: None,
            width: 3840,
            height: 2160,
            pix_fmt: Some("yuv420p10le".into()),
            sample_aspect_ratio: None,
            color_primaries: Some("bt2020".into()),
            color_transfer: Some("smpte2084".into()),
            color_space: Some("bt2020nc".into()),
            color_range: Some("tv".into()),
            avg_frame_rate: None,
            r_frame_rate: None,
            time_base: Rational::new(1, 90_000).unwrap(),
            start_time: None,
            bit_rate: None,
            rotation: 0,
            hdr10: Some(Hdr10Metadata {
                master_display: Some(
                    "G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,50)".into(),
                ),
                max_cll: Some("1000,400".into()),
            }),
            dolby_vision: false,
            has_b_frames: 2,
        }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn subtitles_follow_container_rules() {
        assert_eq!(subtitle_codec_for("mp4", "subrip"), Some("mov_text"));
        assert_eq!(subtitle_codec_for("mp4", "hdmv_pgs_subtitle"), None);
        assert_eq!(subtitle_codec_for("mkv", "mov_text"), Some("srt"));
        assert_eq!(subtitle_codec_for("mkv", "hdmv_pgs_subtitle"), Some("copy"));
        assert_eq!(subtitle_codec_for("webm", "ass"), Some("webvtt"));
        assert_eq!(subtitle_codec_for("ts", "subrip"), None);
        assert_eq!(subtitle_codec_for("gif", "subrip"), None);
    }

    #[test]
    fn color_range_and_hdr10_reach_x265() {
        let v = hdr_video();
        let mut args = Vec::new();
        push_color_and_pixfmt_args(&mut args, &v, false);
        push_hdr_args(&mut args, "libx265", &v);
        let a = strings(&args);
        let at = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].clone());
        assert_eq!(at("-color_range").as_deref(), Some("tv"));
        let params = at("-x265-params").expect("x265 params");
        assert!(params.contains("hdr10=1") && params.contains("repeat-headers=1"));
        assert!(params.contains("master-display=G(13250,34500)"));
        assert!(params.contains("max-cll=1000,400"));

        // SDR sources and other encoders get no HDR parameters.
        let mut sdr = v.clone();
        sdr.color_transfer = Some("bt709".into());
        let mut args = Vec::new();
        push_hdr_args(&mut args, "libx265", &sdr);
        push_hdr_args(&mut args, "hevc_videotoolbox", &v);
        assert!(args.is_empty());
    }

    #[test]
    fn run_cmd_cancellable_kills_long_running_subprocess_mid_flight() {
        let Some(ffmpeg) = crate::discovery::discover_tools().ffmpeg else {
            return;
        };
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            trigger.store(true, Ordering::Release);
        });
        let mut cmd = Command::new(&ffmpeg);
        cmd.args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=30:d=300",
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let started = std::time::Instant::now();
        let res = run_cmd_cancellable(&mut cmd, &cancel);
        assert!(
            matches!(res, Err(ExportError::Cancelled)),
            "expected Cancelled, got {res:?}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "subprocess was not killed promptly: {:?}",
            started.elapsed()
        );
    }
}
