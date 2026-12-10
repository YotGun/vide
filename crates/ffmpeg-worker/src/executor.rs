use crate::encoders::degrade_encoder;
use crate::planner::{plan_export, plan_export_force_full};
use crate::verify::verify_export_basic;
use crossbeam_channel::Sender;
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, ExportPlan, FrameIndex,
    MediaProbeInfo, QualityPreset, RequestedExportMode, ResolutionCap, SegmentKind, TrimSelection,
    VideoStreamInfo,
};
use media_index::safe_input_arg;
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("refusing to overwrite source file")]
    WouldOverwriteSource,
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

fn format_us_seconds(us: i64) -> String {
    let us = us.max(0);
    let secs = us / 1_000_000;
    let rem = us % 1_000_000;
    format!("{secs}.{rem:06}")
}

fn temp_output_path(dest: &Path, container: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "vide_export".to_string());
    parent.join(format!(".{stem}.{ts}.tmp.{container}"))
}

fn temp_work_dir(dest: &Path) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(".vide_smart_{ts}"))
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

    let initial_plan = plan_export(
        selection,
        index,
        probe,
        options,
        capabilities,
        encoders,
        available_hw,
    );

    let result = if initial_plan.mode == ExportMode::Full {
        run_full_resilient(
            ffmpeg_path,
            ffprobe_path,
            &selection.source_path,
            &options.output_path,
            options.copy_audio,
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
            options.copy_audio,
            &initial_plan,
            progress_tx,
            cancel,
        )
    };

    match result {
        Ok(res) => Ok(res),
        Err(ExportError::Cancelled) => Err(ExportError::Cancelled),
        Err(first_err) => {
            // If Copy or Smart fails verification in Native mode, automatically fall back to Full Near-Native!
            if options.requested_mode == RequestedExportMode::Native
                && matches!(initial_plan.mode, ExportMode::Copy | ExportMode::Smart)
            {
                tracing::warn!(
                    "Initial Native mode {:?} failed ({first_err}); falling back to Full Near-Native",
                    initial_plan.mode
                );
                let mut fallback_opts = options.clone();
                fallback_opts.requested_mode = RequestedExportMode::Custom;
                fallback_opts.quality = QualityPreset::Native;
                fallback_opts.resolution = ResolutionCap::Original;
                fallback_opts.container_override = Some(initial_plan.container.clone());
                let full_plan = plan_export_force_full(
                    selection,
                    index,
                    probe,
                    &fallback_opts,
                    capabilities,
                    encoders,
                    available_hw,
                );
                let mut res = run_full_resilient(
                    ffmpeg_path,
                    ffprobe_path,
                    &selection.source_path,
                    &options.output_path,
                    options.copy_audio,
                    &full_plan,
                    encoders,
                    progress_tx,
                    cancel,
                )?;
                let encoder_note = res.fallback_note.take();
                res.fallback_note = Some(match encoder_note {
                    Some(extra) => format!(
                        "Fell back from {:?} to Near-Native encode ({first_err}). {extra}",
                        initial_plan.mode
                    ),
                    None => format!(
                        "Fell back from {:?} to Near-Native encode ({first_err})",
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

/// Run a full re-encode, stepping AMF QVBR → CQP and any hardware encoder → software
/// when FFmpeg rejects the selected encoder. Frame selection stays on the same plan.
#[allow(clippy::too_many_arguments)]
fn run_full_resilient(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    copy_audio: bool,
    plan: &ExportPlan,
    encoders: &EncoderProfileTable,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let mut current = plan.clone();
    let original = current.video_encoder.clone();
    for _ in 0..4 {
        match run_plan_once(
            ffmpeg_path,
            ffprobe_path,
            input,
            dest,
            copy_audio,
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
            Err(err) => {
                let failed = current.video_encoder.clone().unwrap_or_default();
                match degrade_encoder(
                    encoders,
                    &failed,
                    &current.encoder_args,
                    current.quality,
                    current.target_bitrate_kbps,
                ) {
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

#[allow(clippy::too_many_arguments)]
fn run_plan_once(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    copy_audio: bool,
    plan: &ExportPlan,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let tmp_out = temp_output_path(dest, &plan.container);

    let run_res = match plan.mode {
        ExportMode::Copy => {
            run_copy_export(ffmpeg_path, input, &tmp_out, plan, progress_tx, cancel)
        }
        ExportMode::Full => run_full_export(
            ffmpeg_path,
            input,
            &tmp_out,
            copy_audio,
            plan,
            progress_tx,
            cancel,
        ),
        ExportMode::Smart => run_smart_export(
            ffmpeg_path,
            input,
            dest,
            &tmp_out,
            copy_audio,
            plan,
            progress_tx,
            cancel,
        ),
        ExportMode::Gif => run_gif_export(ffmpeg_path, input, &tmp_out, plan, progress_tx, cancel),
    };

    if let Err(e) = run_res {
        let _ = std::fs::remove_file(&tmp_out);
        return Err(e);
    }

    // Verify temp output before atomic rename
    let actual_frames = if plan.mode == ExportMode::Gif {
        let meta = std::fs::metadata(&tmp_out)
            .map_err(|e| ExportError::VerificationFailed(e.to_string()))?;
        if meta.len() < 32 {
            let _ = std::fs::remove_file(&tmp_out);
            return Err(ExportError::VerificationFailed("GIF file is empty".into()));
        }
        plan.expected_frame_count
    } else {
        let strict = matches!(plan.mode, ExportMode::Copy | ExportMode::Smart);
        match verify_export_basic(
            ffprobe_path,
            &tmp_out,
            plan.expected_frame_count,
            plan.expected_duration_us,
            strict,
        ) {
            Ok(n) => n,
            Err(msg) => {
                let _ = std::fs::remove_file(&tmp_out);
                return Err(ExportError::VerificationFailed(msg));
            }
        }
    };

    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&tmp_out, dest)?;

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
        fallback_note: None,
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
    let seg = &plan.segments[0];
    let gif = &plan.gif;

    let scale_part = match gif.max_width {
        Some(w) => format!(",scale='min(iw,{w})':-1:flags=lanczos"),
        None => String::new(),
    };
    let filter_complex = format!(
        "[0:v]fps={fps}{scale_part},split[s0][s1];[s0]palettegen=max_colors={colors}:stats_mode=diff[p];[s1][p]paletteuse=dither={dither}",
        fps = gif.fps.clamp(1, 50),
        colors = gif.max_colors.clamp(8, 256),
        dither = gif.dither.ffmpeg_arg(),
    );
    let loop_val = if gif.loop_forever { "0" } else { "-1" };

    let args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-seek_timestamp".into(),
        "1".into(),
        "-ss".into(),
        format_us_seconds(seg.seek_us).into(),
        "-i".into(),
        safe_input_arg(input),
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-an".into(),
        "-sn".into(),
        "-filter_complex".into(),
        filter_complex.into(),
        "-loop".into(),
        loop_val.into(),
        "-f".into(),
        "gif".into(),
        tmp_out.as_os_str().to_os_string(),
    ];

    spawn_ffmpeg_with_progress(
        ffmpeg_path,
        &args,
        plan.expected_duration_us.max(1),
        0.0,
        1.0,
        "Creating GIF...",
        progress_tx,
        cancel,
    )
}

fn run_copy_export(
    ffmpeg_path: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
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
        "-seek_timestamp".into(),
        "1".into(),
        "-ss".into(),
        format_us_seconds(seg.seek_us).into(),
        "-i".into(),
        safe_input_arg(input),
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
        "-frames:v".into(),
        frame_count.to_string().into(),
        "-c".into(),
        "copy".into(),
        "-avoid_negative_ts".into(),
        "make_zero".into(),
    ];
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
        1.0,
        "Copying streams...",
        progress_tx,
        cancel,
    )
}

fn run_full_export(
    ffmpeg_path: &Path,
    input: &Path,
    tmp_out: &Path,
    copy_audio: bool,
    plan: &ExportPlan,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let seg = &plan.segments[0];
    let enc = plan.video_encoder.as_deref().unwrap_or("libx264");
    let frame_count = seg.end_frame_exclusive.saturating_sub(seg.start_frame);

    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-seek_timestamp".into(),
        "1".into(),
        "-ss".into(),
        format_us_seconds(seg.seek_us).into(),
        "-i".into(),
        safe_input_arg(input),
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
    ];

    let mut vf_parts: Vec<String> = Vec::new();
    if let Some(fps) = plan.target_fps {
        vf_parts.push(format!("fps={fps}"));
    } else {
        args.push("-fps_mode".into());
        args.push("passthrough".into());
        args.push("-frames:v".into());
        args.push(frame_count.to_string().into());
    }
    if let Some(max_h) = plan.resolution.max_height() {
        // Keep aspect ratio and guarantee even width/height for 4:2:0 encoding
        vf_parts.push(format!("scale=-2:'min(ih,{max_h})':flags=lanczos"));
    }
    if !vf_parts.is_empty() {
        args.push("-vf".into());
        args.push(vf_parts.join(",").into());
    }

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
    }

    if copy_audio && plan.container != "webm" {
        args.push("-c:a".into());
        args.push("copy".into());
    } else if plan.container == "webm" {
        args.push("-c:a".into());
        args.push("libopus".into());
        args.push("-b:a".into());
        args.push(plan.quality.audio_bitrate().into());
    } else {
        args.push("-c:a".into());
        args.push("aac".into());
        args.push("-b:a".into());
        args.push(plan.quality.audio_bitrate().into());
    }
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
        1.0,
        &format!("Encoding ({enc})..."),
        progress_tx,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_smart_export(
    ffmpeg_path: &Path,
    input: &Path,
    dest: &Path,
    tmp_out: &Path,
    copy_audio: bool,
    plan: &ExportPlan,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let work_dir = temp_work_dir(dest);
    std::fs::create_dir_all(&work_dir)?;

    let res = run_smart_inner(
        ffmpeg_path,
        input,
        &work_dir,
        tmp_out,
        copy_audio,
        plan,
        progress_tx,
        cancel,
    );
    let _ = std::fs::remove_dir_all(&work_dir);
    res
}

#[allow(clippy::too_many_arguments)]
fn run_smart_inner(
    ffmpeg_path: &Path,
    input: &Path,
    work_dir: &Path,
    tmp_out: &Path,
    _copy_audio: bool,
    plan: &ExportPlan,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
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
                    if cancel.load(Ordering::Relaxed) {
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
                                "-seek_timestamp".into(),
                                "1".into(),
                                "-ss".into(),
                                format_us_seconds(seg.seek_us).into(),
                                "-i".into(),
                                safe_input_arg(input),
                                "-an".into(),
                                "-sn".into(),
                                "-map".into(),
                                "0:v:0".into(),
                                "-fps_mode".into(),
                                "passthrough".into(),
                                "-frames:v".into(),
                                count.to_string().into(),
                                "-c:v".into(),
                                enc.into(),
                            ];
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
                                "-seek_timestamp".into(),
                                "1".into(),
                                "-ss".into(),
                                format_us_seconds(seg.seek_us).into(),
                                "-i".into(),
                                safe_input_arg(input),
                                "-t".into(),
                                format_us_seconds(seg.duration_us).into(),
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

    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        concat_list.as_os_str().to_os_string(),
    ];

    if has_audio {
        args.push("-seek_timestamp".into());
        args.push("1".into());
        args.push("-ss".into());
        args.push(format_us_seconds(full_start_us).into());
        args.push("-t".into());
        args.push(format_us_seconds(full_dur_us).into());
        args.push("-i".into());
        args.push(safe_input_arg(input));
        args.push("-map".into());
        args.push("0:v:0".into());
        args.push("-map".into());
        args.push("1:a?".into());
        args.push("-c:v".into());
        args.push("copy".into());
        if plan.container != "webm" {
            args.push("-c:a".into());
            args.push("copy".into());
        } else {
            // WebM cannot carry the usual AAC recording. Opus has no CRF;
            // its quality mode is a bitrate target.
            args.push("-c:a".into());
            args.push("libopus".into());
            args.push("-b:a".into());
            args.push(plan.quality.audio_bitrate().into());
        }
    } else {
        args.push("-map".into());
        args.push("0:v:0".into());
        args.push("-c:v".into());
        args.push("copy".into());
    }

    if plan.container == "mp4" || plan.container == "m4v" || plan.container == "mov" {
        args.push("-movflags".into());
        args.push("+faststart".into());
    }
    args.push(tmp_out.as_os_str().to_os_string());

    let p_start = total_segs / (total_segs + 1.0);
    spawn_ffmpeg_with_progress(
        ffmpeg_path,
        &args,
        full_dur_us,
        p_start,
        0.98,
        "Joining & muxing...",
        progress_tx,
        cancel,
    )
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
}

#[allow(clippy::too_many_arguments)]
fn spawn_ffmpeg_with_progress(
    ffmpeg_path: &Path,
    args: &[OsString],
    total_us: i64,
    progress_start: f32,
    progress_end: f32,
    stage: &str,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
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

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut current_speed = String::new();

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExportError::Cancelled);
        }
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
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

    let status = child.wait()?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if cancel.load(Ordering::Relaxed) {
        return Err(ExportError::Cancelled);
    }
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
