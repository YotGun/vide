use crate::encoders::{degrade_encoder, is_hardware_encoder};
use crate::join::{plan_export_spans, plan_has_audio};
use crate::native::{self, Job};
use crate::parts::PartCache;
use crate::verify::{source_frames, verify_output};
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
    execute_export_spans(
        ffmpeg_path,
        ffprobe_path,
        std::slice::from_ref(selection),
        index,
        probe,
        options,
        capabilities,
        encoders,
        available_hw,
        &PartCache::default(),
        progress_tx,
        cancel,
    )
}

/// Whether an export with this plan needs parts that [`prepare_export`] can make ahead of time.
pub fn can_prepare(plan: &ExportPlan) -> bool {
    let sound = !plan.spans.is_empty() && plan_has_audio(plan);
    plan.in_process && (sound || frames_to_encode(plan) > 0)
}

/// How many frames an export with this plan encodes again, at most.
pub fn frames_to_encode(plan: &ExportPlan) -> usize {
    let encoded = plan.segments.iter().filter(|s| native::encoded(s));
    encoded.map(|s| native::frames_of(s).len()).sum()
}

/// Encode ahead of time what an export of `input` with this plan will look for in the same cache:
/// the frames before the first keyframe of an exact cut and the sound of joined parts.
pub fn prepare_export(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    cache: &PartCache,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    if !can_prepare(plan)
        || plan.mode == ExportMode::Smart
            && smart_open_gop_boundary(ffprobe_path, input, index, plan, cancel)?.is_some()
    {
        return Ok(());
    }
    with_software_retry(plan, cancel, |plan| {
        let job = Job {
            ffmpeg: ffmpeg_path,
            ffprobe: ffprobe_path,
            input,
            plan,
            index,
            cancel,
        };
        native::prepare(job, cache)
    })
}

/// Export one or more parts of a file as one clip, in source order. Parts that touch or overlap
/// count as one, so splitting a selection never changes what it exports. What [`prepare_export`]
/// has put into `cache` doesn't have to be encoded again.
#[allow(clippy::too_many_arguments)]
pub fn execute_export_spans(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    spans: &[TrimSelection],
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
    cache: &PartCache,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let Some(source) = spans.first().map(|s| s.source_path.as_path()) else {
        return Err(ExportError::VerificationFailed("nothing to export".into()));
    };
    if same_path(source, &options.output_path) {
        return Err(ExportError::WouldOverwriteSource);
    }

    if options.output_path.try_exists()? {
        return Err(ExportError::DestinationExists);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let plan_spans = |full: bool| {
        plan_export_spans(
            spans,
            index,
            probe,
            options,
            capabilities,
            encoders,
            available_hw,
            full,
        )
    };
    let initial_plan = plan_spans(false);

    if matches!(
        options.requested_mode,
        RequestedExportMode::Custom(_) | RequestedExportMode::Gif
    ) && initial_plan.spans.len() > crate::join::MAX_DIRECT_SPANS
    {
        return crate::join::via_mezzanine(
            ffmpeg_path,
            ffprobe_path,
            spans,
            index,
            probe,
            options,
            capabilities,
            encoders,
            available_hw,
            cache,
            progress_tx,
            cancel,
        );
    }

    if let RequestedExportMode::Custom(settings) = options.requested_mode {
        return crate::custom::run(
            ffmpeg_path,
            ffprobe_path,
            source,
            &options.output_path,
            &initial_plan,
            index,
            settings,
            progress_tx,
            cancel,
        );
    }

    let run_full = |note: String| -> Result<ExportResult, ExportError> {
        let mut res = run_full_resilient(
            ffmpeg_path,
            ffprobe_path,
            source,
            &options.output_path,
            &plan_spans(true),
            index,
            encoders,
            cache,
            progress_tx,
            cancel,
        )?;
        res.fallback_note = Some(match res.fallback_note.take() {
            Some(extra) => format!("{note}. {extra}"),
            None => note,
        });
        Ok(res)
    };

    // Smart render copies the middle from keyframe K1 to keyframe K2. In open-GOP H.264 the
    // keyframe flag also marks non-IDR I-frames whose neighbours reference the previous GOP;
    // copying from there gives an undecodable middle. Go straight to a full encode instead.
    if initial_plan.mode == ExportMode::Smart
        && let Some(k) =
            smart_open_gop_boundary(ffprobe_path, source, index, &initial_plan, cancel)?
    {
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        tracing::info!("keyframe {k} is not an IDR frame (open GOP); smart render skipped");
        return run_full(
            "Open-GOP source: a smart render can't copy from its keyframes, so the clip was fully re-encoded".into(),
        );
    }

    let result = if initial_plan.mode == ExportMode::Full {
        run_full_resilient(
            ffmpeg_path,
            ffprobe_path,
            source,
            &options.output_path,
            &initial_plan,
            index,
            encoders,
            cache,
            progress_tx,
            cancel,
        )
    } else {
        run_plan_once(
            ffmpeg_path,
            ffprobe_path,
            source,
            &options.output_path,
            &initial_plan,
            index,
            cache,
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
                run_full(format!(
                    "Fell back from {:?} to a full encode ({first_err})",
                    initial_plan.mode
                ))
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
    let mut bounds: Vec<usize> = plan
        .segments
        .iter()
        .filter(|s| s.kind == SegmentKind::Copy)
        .flat_map(|s| [s.start_frame, s.end_frame_exclusive])
        // A copy that ends mid-GOP (a stream without reordering) has no keyframe to check there.
        .filter(|&k| index.get(k).is_some_and(|e| e.keyframe))
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let found = std::sync::Mutex::new(None);
    crate::join::run_pool(&bounds, crate::join::io_workers(), |_, &k| {
        if found.lock().unwrap().is_none()
            && h264_packet_is_idr(ffprobe, source, index, k, cancel)? == Some(false)
        {
            *found.lock().unwrap() = Some(k);
        }
        Ok(())
    })?;
    Ok(found.into_inner().unwrap())
}

/// Whether the packet of frame `k` holds an IDR slice (NAL type 5), from its bytes.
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
    let idr = |bytes: &[u8]| {
        let types = h264_nal_types(bytes).unwrap_or_default();
        if types.contains(&5) {
            Some(true)
        } else if types.contains(&1) {
            Some(false)
        } else {
            None
        }
    };
    if let Some(answer) = media_index::mp4::frame_bytes(source, entry.pts)
        .as_deref()
        .and_then(idr)
    {
        return Ok(Some(answer));
    }
    let secs = entry.pts as f64 * tb.num as f64 / tb.den as f64;
    // Most demuxers land right on a keyframe, so one packet is enough. Where they don't (seeks in
    // MPEG-TS are inexact), read the two seconds that end at the frame.
    let one = format!("{:.6}%+#1", secs + 0.002);
    let two_seconds = format!("{:.6}%{:.6}", (secs - 2.0).max(0.0), secs + 0.05);
    for interval in [one, two_seconds] {
        if let Some(bytes) = packet_bytes(ffprobe, source, &interval, entry.pts, cancel)? {
            return Ok(idr(&bytes));
        }
    }
    Ok(None)
}

/// The bytes of the video packet with this timestamp, if it is among the ones in `interval`.
fn packet_bytes(
    ffprobe: &Path,
    source: &Path,
    interval: &str,
    pts: i64,
    cancel: &AtomicBool,
) -> Result<Option<Vec<u8>>, ExportError> {
    let mut cmd = Command::new(ffprobe);
    cmd.args(["-v", "error", "-select_streams", "v:0", "-read_intervals"])
        .arg(interval)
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
    let packets = json.get("packets").and_then(|v| v.as_array());
    Ok(packets
        .into_iter()
        .flatten()
        .find(|p| p.get("pts").and_then(|v| v.as_i64()) == Some(pts))
        .and_then(|p| p.get("data")?.as_str())
        .map(hexdump_bytes))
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

/// Run a full re-encode, with the software encoder if the hardware one fails. Frame selection
/// stays on the same plan.
#[allow(clippy::too_many_arguments)]
fn run_full_resilient(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    encoders: &EncoderProfileTable,
    cache: &PartCache,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let run = |plan: &ExportPlan| {
        run_plan_once(
            ffmpeg_path,
            ffprobe_path,
            input,
            dest,
            plan,
            index,
            cache,
            progress_tx,
            cancel,
        )
    };
    let err = match run(plan) {
        Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
        Err(_) if cancel.load(Ordering::Acquire) => return Err(ExportError::Cancelled),
        Err(e) => e,
        done => return done,
    };
    let failed = plan.video_encoder.as_deref().unwrap_or_default();
    let Some((encoder, encoder_args)) = degrade_encoder(encoders, failed) else {
        return Err(err);
    };
    tracing::warn!("encoder {failed} failed ({err}); retrying with {encoder}");
    let mut done = run(&ExportPlan {
        video_encoder: Some(encoder.clone()),
        encoder_args,
        ..plan.clone()
    })?;
    let note = format!("Encoder {failed} failed; used {encoder}");
    done.fallback_note = Some(match done.fallback_note.take() {
        Some(prev) => format!("{prev}. {note}"),
        None => note,
    });
    Ok(done)
}

/// Where the source of an export is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decoder {
    Processor,
    /// On the GPU. FFmpeg waits for every picture and copies it back.
    Gpu,
    /// On the GPU, where the pictures stay until its encoder or [`download`] takes them. That is
    /// three times as fast, because the next picture is decoded meanwhile.
    GpuFrames,
}

pub(crate) fn decoder(plan: &ExportPlan) -> Decoder {
    if !plan.hardware_decode || HWACCEL.is_none() {
        return Decoder::Processor;
    }
    let video = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    // FFmpeg turns pictures itself unless told otherwise, and only in memory.
    let upright = plan.in_process || video.is_some_and(|v| v.rotation == 0);
    let frames = cfg!(windows) && upright && gpu_format(plan).is_some();
    let encoder = plan.video_encoder.as_deref().unwrap_or("");
    match plan.mode {
        ExportMode::Copy => Decoder::Processor,
        // A hardware encoder shares its engine with the decoder. Unless it takes the pictures
        // right there, decoding on the processor is faster.
        ExportMode::Smart | ExportMode::Full if is_hardware_encoder(encoder) => {
            if frames && takes_gpu_frames(encoder) {
                Decoder::GpuFrames
            } else {
                Decoder::Processor
            }
        }
        ExportMode::Smart => Decoder::Processor,
        ExportMode::Full | ExportMode::Gif if frames => Decoder::GpuFrames,
        ExportMode::Full | ExportMode::Gif => Decoder::Gpu,
    }
}

pub(crate) fn decodes_on_gpu(plan: &ExportPlan) -> bool {
    decoder(plan) != Decoder::Processor
}

/// Encoders that read Direct3D 11 pictures.
fn takes_gpu_frames(encoder: &str) -> bool {
    encoder.ends_with("_amf") || encoder.ends_with("_nvenc")
}

/// Whether the encoder takes the decoded pictures right on the GPU.
pub(crate) fn stays_on_gpu(plan: &ExportPlan) -> bool {
    decoder(plan) == Decoder::GpuFrames
        && takes_gpu_frames(plan.video_encoder.as_deref().unwrap_or(""))
}

/// The plan's encoder and its settings, for pictures decoded with [`hwdec_args`].
fn push_encoder(args: &mut Vec<OsString>, plan: &ExportPlan) {
    let encoder = plan.video_encoder.as_deref().unwrap_or("libx264");
    let on_gpu = stays_on_gpu(plan);
    let download = download(plan);
    if !on_gpu && !download.is_empty() {
        args.extend(["-vf".into(), download.trim_end_matches(',').into()]);
    }
    args.extend(["-c:v".into(), encoder.into()]);
    args.extend(plan.encoder_args.iter().map(OsString::from));
    if let Some(v) = plan.probe.as_ref().and_then(|p| p.video.as_ref()) {
        let strict_profile = plan.mode == ExportMode::Smart;
        push_color_and_pixfmt_args(args, v, on_gpu, strict_profile);
        push_hdr_args(args, encoder, v);
    }
}

/// How a GPU stores the decoded pictures.
fn gpu_format(plan: &ExportPlan) -> Option<&'static str> {
    let video = plan.probe.as_ref()?.video.as_ref()?;
    match video.pix_fmt.as_deref()? {
        "yuv420p" => Some("nv12"),
        "yuv420p10le" => Some("p010le"),
        _ => None,
    }
}

/// The filters that fetch pictures decoded with [`hwdec_args`], for filters and encoders on the
/// processor. Empty if they are there already.
pub(crate) fn download(plan: &ExportPlan) -> String {
    match gpu_format(plan) {
        Some(format) if decoder(plan) == Decoder::GpuFrames => {
            format!("hwdownload,format={format},")
        }
        _ => String::new(),
    }
}

/// Input options that decode on the GPU. FFmpeg decodes on the processor by itself when the GPU
/// can't take the format; [`with_software_retry`] covers everything else.
pub(crate) fn hwdec_args(plan: &ExportPlan) -> Vec<OsString> {
    let options: &[&str] = match (decoder(plan), HWACCEL) {
        (Decoder::Processor, _) | (_, None) => &[],
        (Decoder::Gpu, Some(name)) => &["-hwaccel", name],
        // An encoder holds on to some pictures. Without room for them the decoder skips frames,
        // and FFmpeg calls that a success.
        (Decoder::GpuFrames, Some(name)) => &[
            "-hwaccel",
            name,
            "-hwaccel_output_format",
            "d3d11",
            "-extra_hw_frames",
            "16",
        ],
    };
    options.iter().map(OsString::from).collect()
}

/// FFmpeg's `-hwaccel` value that decodes with any vendor's driver, for exports and saved frames.
/// Not on macOS: VideoToolbox returned different colour samples than the stream holds.
pub const HWACCEL: Option<&str> = if cfg!(windows) {
    Some("d3d11va")
} else if cfg!(target_os = "macos") {
    None
} else {
    Some("auto")
};

/// Run an export that may decode on the GPU, and again on the processor if that fails.
pub(crate) fn with_software_retry<T>(
    plan: &ExportPlan,
    cancel: &AtomicBool,
    run: impl Fn(&ExportPlan) -> Result<T, ExportError>,
) -> Result<T, ExportError> {
    match run(plan) {
        Err(e @ (ExportError::FfmpegFailed { .. } | ExportError::VerificationFailed(_)))
            if decodes_on_gpu(plan) && !cancel.load(Ordering::Acquire) =>
        {
            tracing::warn!("export with hardware decoding failed ({e}); decoding in software");
            run(&ExportPlan {
                hardware_decode: false,
                ..plan.clone()
            })
        }
        done => done,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_plan_once(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    cache: &PartCache,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    with_software_retry(plan, cancel, |plan| {
        run_plan(
            ffmpeg_path,
            ffprobe_path,
            input,
            dest,
            plan,
            index,
            cache,
            progress_tx,
            cancel,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn run_plan(
    ffmpeg_path: &Path,
    ffprobe_path: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    cache: &PartCache,
    progress_tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let work = staging_dir(dest)?;
    let tmp_out = work.path().join(format!("clip.{}", plan.container));

    let publish = |frames: usize, note: Option<String>| {
        publish_export(&tmp_out, dest, cancel)?;
        report(progress_tx, 1.0, "", "Done");
        Ok(ExportResult {
            output_path: dest.to_path_buf(),
            actual_mode: plan.mode,
            frame_count: frames,
            fallback_note: note,
        })
    };
    if plan.in_process {
        let job = Job {
            ffmpeg: ffmpeg_path,
            ffprobe: ffprobe_path,
            input,
            plan,
            index,
            cancel,
        };
        let done = native::run(job, cache, &tmp_out, progress_tx);
        match done {
            Ok(frames) => return publish(frames, None),
            Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
            // FFmpeg puts encoded and copied packets together only for H.264.
            Err(e)
                if plan.mode == ExportMode::Smart
                    && !native::is_h264(plan)
                    && plan.segments.iter().any(native::encoded) =>
            {
                return Err(e);
            }
            Err(e) => {
                tracing::info!("exporting with FFmpeg instead: {e}");
                let _ = std::fs::remove_file(&tmp_out);
            }
        }
    }
    let plan = &ExportPlan {
        in_process: false,
        ..plan.clone()
    };

    let joined = !plan.spans.is_empty();
    let run = |extras: bool| match plan.mode {
        ExportMode::Smart | ExportMode::Full if joined => crate::join::run(
            ffmpeg_path,
            ffprobe_path,
            input,
            work.path(),
            &tmp_out,
            plan,
            progress_tx,
            cancel,
        ),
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
        ExportMode::Gif => crate::gif::run(ffmpeg_path, input, &tmp_out, plan, progress_tx, cancel),
    };

    // Subtitle / data tracks are kept when the container accepts them. Some (e.g. proprietary
    // metadata tracks) are rejected by the muxer: retry the same mode without them rather than
    // falling back to a lossy re-encode.
    let kept_extras = plan.mode != ExportMode::Gif && !extra_stream_args(plan, 0).is_empty();
    let has_extras = kept_extras && !joined;
    let mut note = (kept_extras && joined)
        .then(|| "Subtitle and data tracks are not kept when segments are joined".to_string());
    // The source frames to compare with don't depend on the output: decode them meanwhile.
    let (run_res, source) = std::thread::scope(|scope| {
        let source = scope.spawn(|| source_frames(ffmpeg_path, input, plan, cancel));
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
        let source = source.join().unwrap_or_else(|_| {
            Err(ExportError::VerificationFailed(
                "source frame worker panicked".into(),
            ))
        });
        (run_res, source)
    });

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

    report(progress_tx, 0.98, "", "Verifying...");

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
        let verify_res = source.and_then(|source| {
            verify_output(ffmpeg_path, ffprobe_path, &tmp_out, plan, &source, cancel)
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

    publish(actual_frames, note)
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
    ];
    args.extend(hwdec_args(plan));
    args.extend(decode_from_keyframe(
        plan,
        input,
        seg.keyframe_seek_us,
        seg.seek_us,
    ));
    args.extend([
        "-t".into(),
        format_us_seconds(seg.duration_us).into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "0:a?".into(),
    ]);

    args.push("-fps_mode".into());
    args.push("passthrough".into());
    args.push("-frames:v".into());
    args.push(frame_count.to_string().into());

    push_encoder(&mut args, plan);
    if (enc.contains("hevc") || enc.contains("265"))
        && (plan.container == "mp4" || plan.container == "m4v" || plan.container == "mov")
    {
        args.push("-tag:v".into());
        args.push("hvc1".into());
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
    let vinfo = plan.probe.as_ref().and_then(|p| p.video.as_ref());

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
                    render_segment(
                        ffmpeg_path,
                        input,
                        plan,
                        seg,
                        &seg_path,
                        "mpegts",
                        cancel,
                        &|local, speed| {
                            report(report_tx, 0.05 + local * 0.7, speed, "Smart rendering...")
                        },
                    )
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

/// Write one video-only segment to `out`: copied packets, or an encode of the stored frames.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_segment(
    ffmpeg_path: &Path,
    input: &Path,
    plan: &ExportPlan,
    seg: &media_core::ExportSegment,
    out: &Path,
    format: &str,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32, &str),
) -> Result<(), ExportError> {
    let vinfo = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    let count = seg.end_frame_exclusive.saturating_sub(seg.start_frame);
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-progress".into(),
        "pipe:1".into(),
    ];
    match seg.kind {
        SegmentKind::Reencode => {
            // Encode the frames as stored, like the copied middle; the
            // display rotation is restored once on the final mux.
            args.push("-noautorotate".into());
            args.extend(hwdec_args(plan));
            args.extend(video_seek_args(
                plan,
                input,
                seg.keyframe_seek_us,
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
            ]);
            push_encoder(&mut args, plan);
        }
        SegmentKind::Copy => {
            args.extend([
                OsString::from("-ss"),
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
            ]);
            if format == "mpegts" {
                args.push("-bsf:v".into());
                args.push(
                    match vinfo.map(|v| v.codec_name.as_str()) {
                        Some("hevc") => "hevc_mp4toannexb",
                        _ => "h264_mp4toannexb",
                    }
                    .into(),
                );
            }
        }
    }
    args.push("-f".into());
    args.push(format.into());
    args.push(out.as_os_str().to_os_string());
    run_ffmpeg(
        ffmpeg_path,
        &args,
        seg.duration_us.max(1),
        cancel,
        on_progress,
    )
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
pub(crate) fn push_hdr_args(args: &mut Vec<OsString>, encoder: &str, v: &VideoStreamInfo) {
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
pub(crate) fn input_seek_arg(plan: &ExportPlan, raw_us: i64) -> OsString {
    let origin = plan
        .probe
        .as_ref()
        .and_then(|p| p.start_time_us)
        .unwrap_or(0);
    format_us_seconds((raw_us - origin).max(0)).into()
}

/// Where to seek for the keyframe around `keyframe_us`, and the options for it.
///
/// MP4 and Matroska keep an index and land on the last keyframe before the seek point, so it lies
/// just inside the wanted one. FFmpeg would then drop that keyframe for being too early, which the
/// option prevents. Other demuxers may land on any packet around there. For them the point
/// lies before the keyframe, and the decoder skips ahead to it.
pub(crate) fn keyframe_seek_point(plan: &ExportPlan, keyframe_us: i64) -> (Vec<OsString>, i64) {
    let format = plan.probe.as_ref().map_or("", |p| p.format_name.as_str());
    let indexed = format
        .split(',')
        .any(|f| matches!(f, "mov" | "mp4" | "matroska" | "webm"));
    if indexed {
        (
            vec!["-noaccurate_seek".into()],
            keyframe_us + copy_seek_shift_us(plan),
        )
    } else {
        (Vec::new(), (keyframe_us - 2_000).max(0))
    }
}

/// Input options to read `input` from a keyframe on, and the time of `target_us` on that clock.
pub(crate) fn from_keyframe(
    plan: &ExportPlan,
    input: &Path,
    keyframe_us: i64,
    target_us: i64,
) -> (Vec<OsString>, String) {
    // Input time starts at the seek point, and the keyframe may lie a little before it.
    const ORIGIN_US: i64 = 1_000_000;
    let (mut args, seek) = keyframe_seek_point(plan, keyframe_us);
    args.extend([
        "-itsoffset".into(),
        format_us_seconds(ORIGIN_US).into(),
        "-ss".into(),
        input_seek_arg(plan, seek),
        "-i".into(),
        safe_input_arg(input),
    ]);
    (args, format_us_seconds(ORIGIN_US + target_us - seek))
}

/// Read `input` from a keyframe on and output what comes from `target_us` on, starting at 0.
fn decode_from_keyframe(
    plan: &ExportPlan,
    input: &Path,
    keyframe_us: i64,
    target_us: i64,
) -> Vec<OsString> {
    let (mut args, start) = from_keyframe(plan, input, keyframe_us, target_us);
    args.extend(["-ss".into(), start.into()]);
    args
}

/// [`decode_from_keyframe`] when only the picture is used. FFmpeg 6 can then rebase MPEG-TS against
/// the video stream instead of the container, so that keeps raw timestamps for the output seek.
/// The input seek is always relative to the container start.
pub(crate) fn video_seek_args(
    plan: &ExportPlan,
    input: &Path,
    keyframe_us: i64,
    target_us: i64,
) -> Vec<OsString> {
    let ts = plan
        .probe
        .as_ref()
        .is_some_and(|p| p.format_name == "mpegts");
    if !ts {
        return decode_from_keyframe(plan, input, keyframe_us, target_us);
    }
    let (mut args, seek) = keyframe_seek_point(plan, keyframe_us);
    args.extend([
        "-copyts".into(),
        "-ss".into(),
        input_seek_arg(plan, seek),
        "-i".into(),
        safe_input_arg(input),
        "-ss".into(),
        format_us_seconds(target_us).into(),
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

pub(crate) fn push_color_and_pixfmt_args(
    args: &mut Vec<OsString>,
    v: &VideoStreamInfo,
    on_gpu: bool,
    strict_profile: bool,
) {
    // Pictures that stay on the GPU keep their format.
    if let Some(pf) = &v.pix_fmt
        && !on_gpu
    {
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
        std::thread::sleep(std::time::Duration::from_millis(3));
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
    run_ffmpeg(ffmpeg_path, args, total_us, cancel, &|local, speed| {
        let fraction = progress_start + local * (progress_end - progress_start);
        report(progress_tx, fraction, speed, stage);
    })
}

pub(crate) fn report(tx: Option<&Sender<ExportProgress>>, fraction: f32, speed: &str, stage: &str) {
    if let Some(tx) = tx {
        let _ = tx.try_send(ExportProgress {
            fraction,
            speed: speed.to_string(),
            stage: stage.to_string(),
        });
    }
}

/// A graphics driver can stop answering without an error, and FFmpeg then waits forever. After
/// this long without a new frame the export goes on without the GPU.
const GPU_STALL: std::time::Duration = std::time::Duration::from_secs(20);

/// Run FFmpeg to the end, reporting progress as `(fraction of total_us, speed)`.
pub(crate) fn run_ffmpeg(
    ffmpeg_path: &Path,
    args: &[OsString],
    total_us: i64,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32, &str),
) -> Result<(), ExportError> {
    run_ffmpeg_within(ffmpeg_path, args, total_us, GPU_STALL, cancel, on_progress)
}

fn run_ffmpeg_within(
    ffmpeg_path: &Path,
    args: &[OsString],
    total_us: i64,
    gpu_stall: std::time::Duration,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32, &str),
) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    let mut cmd = Command::new(ffmpeg_path);
    #[cfg(windows)]
    {
        // Software encoders use every core. Playback and other apps go first.
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
        let software = |a: &OsString| {
            a.to_str().is_some_and(|a| {
                matches!(a, "libx264" | "libx265" | "libsvtav1" | "libvpx-vp9")
                    || a.starts_with("libaom")
            })
        };
        let priority = if args.iter().any(software) {
            BELOW_NORMAL_PRIORITY_CLASS
        } else {
            0
        };
        cmd.creation_flags(CREATE_NO_WINDOW | priority);
    }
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
    let uses_gpu = args
        .iter()
        .filter_map(|a| a.to_str())
        .any(|a| a == "-hwaccel" || !a.contains(['/', '\\', '.']) && is_hardware_encoder(a));
    let mut position = (0i64, 0i64);
    let mut moved = std::time::Instant::now();

    loop {
        if uses_gpu && moved.elapsed() > gpu_stall {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExportError::FfmpegFailed {
                code: None,
                stderr: "the graphics driver stopped responding".into(),
            });
        }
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
        if let Some(frame) = trimmed.strip_prefix("frame=")
            && let Ok(frame) = frame.trim().parse()
            && frame != position.0
        {
            position.0 = frame;
            moved = std::time::Instant::now();
        }
        if let Some(v) = trimmed.strip_prefix("speed=") {
            current_speed = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("out_time_us=")
            && let Ok(out_us) = v.trim().parse::<i64>()
        {
            if out_us != position.1 {
                position.1 = out_us;
                moved = std::time::Instant::now();
            }
            let local = (out_us as f32 / total_us.max(1) as f32).clamp(0.0, 1.0);
            on_progress(local, &current_speed);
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
        std::thread::sleep(std::time::Duration::from_millis(3));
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
        push_color_and_pixfmt_args(&mut args, &v, false, false);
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
    fn a_silent_gpu_run_is_stopped_and_a_software_run_is_left_alone() {
        let Some(ffmpeg) = crate::discovery::discover_tools().ffmpeg else {
            return;
        };
        // Two frames, `seconds` apart.
        let run = |gpu: bool, seconds: u32| {
            let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-v", "error"]
                .map(OsString::from)
                .to_vec();
            if gpu {
                args.extend(["-hwaccel", "none"].map(OsString::from));
            }
            args.extend(["-progress", "pipe:1", "-re", "-f", "lavfi", "-i"].map(OsString::from));
            args.push(format!("color=c=black:s=64x64:r=1/{seconds}:d={}", seconds * 2).into());
            args.extend(["-f", "null", "-"].map(OsString::from));
            let stall = std::time::Duration::from_millis(1500);
            let cancel = AtomicBool::new(false);
            run_ffmpeg_within(&ffmpeg, &args, 1, stall, &cancel, &|_, _| {})
        };
        let started = std::time::Instant::now();
        match run(true, 60) {
            Err(ExportError::FfmpegFailed { code: None, stderr }) => {
                assert!(stderr.contains("graphics driver"), "{stderr}");
            }
            other => panic!("{other:?}"),
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        run(false, 3).unwrap();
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
