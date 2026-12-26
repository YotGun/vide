//! Custom always decodes the selected interval. The FPS selector can discard
//! frames, never synthesize them. All attempts use the same range and filters.
use crate::encoders::{custom_encoder, is_hardware_encoder};
use crate::executor::{
    ExportError, ExportProgress, ExportResult, decodes_on_gpu, publish_export,
    spawn_ffmpeg_with_progress, staging_dir, with_software_retry,
};
use crate::verify::{source_frames, verify_resemblance};
use crossbeam_channel::Sender;
use media_core::{CustomSettings, ExportMode, ExportPlan, FrameIndex, Preset, StreamAction};
use std::{
    ffi::OsString,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const AUDIO_BPS: u64 = 128_000;

/// Budget the complete MP4, including headers, packet tables and AAC padding.
/// The hard limit is enforced separately on the muxed file.
pub fn target_budget(bytes: u64, duration_us: i64, audio: bool) -> Option<u64> {
    let seconds = duration_us.max(1) as f64 / 1e6;
    let payload = bytes.checked_sub(8192 + bytes / 20)?;
    let total = (payload as f64 * 8.0 / seconds) as u64;
    let video = total.checked_sub(if audio { AUDIO_BPS } else { 0 })?;
    (video >= 32_000).then_some(video.min(200_000_000))
}

fn reduced_rate(plan: &ExportPlan, s: CustomSettings) -> Option<u32> {
    let v = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    let source = v
        .and_then(|v| v.avg_frame_rate.or(v.r_frame_rate))
        .map(|r| r.as_f64())
        .unwrap_or(0.);
    (s.fps > 0
        && (source <= 0.
            || (s.fps as f64) < source
            || plan.probe.as_ref().is_some_and(|p| p.is_vfr)))
    .then_some(s.fps)
}

/// Output time in seconds of every selected frame.
fn output_times<'a>(plan: &'a ExportPlan, index: &'a FrameIndex) -> impl Iterator<Item = f64> + 'a {
    let tick = index.time_base.as_f64();
    let mut offset = 0;
    plan.segments.iter().flat_map(move |seg| {
        let frames = &index.entries[seg.start_frame..seg.end_frame_exclusive];
        let base = offset as f64 / 1e6;
        offset += seg.end_us - seg.start_us;
        frames
            .iter()
            .map(move |e| base + (e.pts - frames[0].pts) as f64 * tick)
    })
}

/// Frames are timed in whole microseconds, so one can sit a hair before its bucket.
const BUCKET_EPS: f64 = 0.001;

/// `hardware` is the graphics card's encoder for a Fast export, if there is one.
pub(crate) fn configure(
    plan: &mut ExportPlan,
    s: CustomSettings,
    index: &FrameIndex,
    hardware: Option<&str>,
) {
    let rate = reduced_rate(plan, s);
    if let Some(fps) = rate {
        let mut last = -1.;
        plan.expected_frame_count = output_times(plan, index)
            .filter(|t| {
                let bucket = (t * fps as f64 + BUCKET_EPS).floor();
                let keep = bucket > last;
                last = bucket;
                keep
            })
            .count();
    }
    let (w, h) = plan
        .probe
        .as_ref()
        .and_then(|p| p.video.as_ref())
        .map(|v| s.dimensions(v))
        .unwrap_or((0, 0));
    let seconds = plan.expected_duration_us as f64 / 1e6;
    let audio = plan.streams.iter().any(|a| a.kind == "audio");
    let bpp = match s.preset {
        Preset::High => 0.17,
        Preset::Medium => 0.09,
        Preset::Low => 0.04,
        Preset::Target => 0.11,
    };
    plan.estimated_size_bytes = s.limit().unwrap_or_else(|| {
        let video = w as f64 * h as f64 * bpp * plan.expected_frame_count as f64;
        let sound = if audio {
            seconds * AUDIO_BPS as f64
        } else {
            0.
        };
        ((video + sound) * 1.03 / 8.0) as u64 + 2048
    });
    plan.ui_label = format!("RE-ENCODE / MP4 / {w}×{h}");
    plan.container = "mp4".into();
    set_encoder(plan, s, hardware);
}

fn set_encoder(plan: &mut ExportPlan, s: CustomSettings, hardware: Option<&str>) {
    let (encoder, args) = custom_encoder(hardware, s.preset);
    for stream in &mut plan.streams {
        stream.action = StreamAction::Reencode {
            encoder: if stream.kind == "video" {
                encoder.clone()
            } else {
                stream.map_spec = "0:a:0?".into();
                "aac".into()
            },
        };
    }
    plan.video_encoder = Some(encoder);
    plan.encoder_args = args;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    ffmpeg: &Path,
    ffprobe: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    s: CustomSettings,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let err = match run_with(ffmpeg, ffprobe, input, dest, plan, index, s, tx, cancel) {
        Err(
            e @ (ExportError::FfmpegFailed { .. }
            | ExportError::VerificationFailed(_)
            | ExportError::TargetTooSmall),
        ) if !cancel.load(Ordering::Acquire) => e,
        done => return done,
    };
    let failed = plan.video_encoder.as_deref().unwrap_or_default();
    if !is_hardware_encoder(failed) {
        return Err(err);
    }
    tracing::warn!("encoder {failed} failed ({err}); retrying with libx264");
    let mut software = plan.clone();
    set_encoder(&mut software, s, None);
    let mut done = run_with(
        ffmpeg, ffprobe, input, dest, &software, index, s, tx, cancel,
    )?;
    done.fallback_note = Some(format!("Encoder {failed} failed; used libx264"));
    Ok(done)
}

/// Export with the plan's encoder.
#[allow(clippy::too_many_arguments)]
fn run_with(
    ffmpeg: &Path,
    ffprobe: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    s: CustomSettings,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    with_software_retry(plan, cancel, |plan| {
        std::thread::scope(|scope| {
            // Only a picture the GPU decoded needs a second look.
            let source = decodes_on_gpu(plan)
                .then(|| scope.spawn(|| source_frames(ffmpeg, input, plan, cancel)));
            let resembles = |output: &Path| match source {
                Some(worker) => {
                    let source = worker.join().unwrap_or_else(|_| Ok(Vec::new()))?;
                    verify_resemblance(ffmpeg, output, &source, cancel)
                }
                None => Ok(()),
            };
            encode(
                ffmpeg, ffprobe, input, dest, plan, index, s, resembles, tx, cancel,
            )
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn encode(
    ffmpeg: &Path,
    ffprobe: &Path,
    input: &Path,
    dest: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
    s: CustomSettings,
    resembles: impl FnOnce(&Path) -> Result<(), ExportError>,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let work = staging_dir(dest)?;
    let tmp = work.path().join("clip.mp4");
    let probe = plan.probe.as_ref();
    let video = probe
        .and_then(|p| p.video.as_ref())
        .ok_or_else(|| ExportError::VerificationFailed("Video information unavailable".into()))?;
    let audio = probe.is_some_and(|p| !p.audio_streams.is_empty());
    let limit = s.limit();
    let mut bps = limit
        .map(|bytes| {
            target_budget(bytes, plan.expected_duration_us, audio)
                .ok_or(ExportError::TargetTooSmall)
        })
        .transpose()?;
    let (w, h) = s.dimensions(video);
    let (inputs, mut graph) = crate::join::video_source(plan, input);
    if let Some(fps) = reduced_rate(plan, s) {
        let (n, last) = output_times(plan, index)
            .enumerate()
            .last()
            .unwrap_or_default();
        let eps = BUCKET_EPS;
        let bucket = (last * fps as f64 + eps).floor() as i64;
        // Keep IN and, when there is a second output sample, make the final
        // bucket show OUT. Never extend the selection to fill an empty bucket.
        graph.push_str(&format!("select='eq(n,0)+if(gte(floor(t*{fps}+{eps}),{bucket}),eq(n,{n})*gt({bucket},0),gt(floor(t*{fps}+{eps}),floor(prev_selected_t*{fps}+{eps})))',settb=AVTB,setpts='round(floor(T*{fps}+{eps})/({fps}*TB))',"));
    }
    graph.push_str(&format!("scale={w}:{h}:flags=lanczos[v]"));
    let joined = !plan.spans.is_empty();
    let mut base: Vec<OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-n",
        "-progress",
        "pipe:1",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    base.extend(inputs);
    if audio && joined {
        crate::join::run_pool(&plan.spans, crate::join::io_workers(), |i, _| {
            crate::join::audio_parts(
                ffmpeg,
                input,
                work.path(),
                plan,
                "0:a:0",
                i,
                cancel,
                &|_, _| {},
            )
        })?;
        base.extend(["-f", "concat", "-safe", "0", "-i"].map(OsString::from));
        base.push(crate::join::write_audio_list(work.path(), plan)?.into());
    }
    base.extend(
        [
            "-filter_complex",
            &graph,
            "-map",
            "[v]",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:1000000",
            "-c:v",
            plan.video_encoder.as_deref().unwrap_or("libx264"),
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ]
        .map(OsString::from),
    );
    base.extend(plan.encoder_args.iter().map(OsString::from));
    if let Some(end) = plan.spans.last() {
        // Joining loses the frame rate, and FFmpeg 5 then gives frames no length. The MP4 ends
        // too early for its last frame to show.
        let us = (end.end_us - end.last_us).max(1);
        base.push("-bsf:v".into());
        base.push(format!("setts=pts=PTS:dts=DTS:duration=if(DURATION\\,DURATION\\,{us})").into());
    }
    if audio {
        if joined {
            let map = format!("{}:a:0", plan.segments.len());
            base.extend(["-map", &map].map(OsString::from));
        } else {
            let seg = &plan.segments[0];
            let start = seg.start_us as f64 / 1e6;
            let af = format!(
                "atrim=start={start:.6}:end={:.6},asetpts=PTS-({start:.6})/TB",
                seg.end_us as f64 / 1e6,
            );
            base.extend(["-map", "0:a:0", "-af", &af].map(OsString::from));
        }
        base.extend(["-c:a", "aac", "-b:a", "128k", "-ac", "2"].map(OsString::from));
    }
    for attempt in 0..3 {
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        let mut args = base.clone();
        if let Some(rate) = bps {
            args.extend([
                "-b:v".into(),
                rate.to_string().into(),
                // Loose enough to spend the whole budget where the picture needs it. The size
                // of the finished file is what counts, and it is checked below.
                "-maxrate".into(),
                (rate * 2).to_string().into(),
                "-bufsize".into(),
                (rate * 4).to_string().into(),
            ] as [OsString; 6]);
        }
        args.push(tmp.clone().into_os_string());
        spawn_ffmpeg_with_progress(
            ffmpeg,
            &args,
            plan.expected_duration_us,
            0.,
            0.96,
            if attempt == 0 {
                "Encoding"
            } else {
                "Refining size"
            },
            tx,
            cancel,
        )?;
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        let size = std::fs::metadata(&tmp)?.len();
        if let (Some(max), Some(rate)) = (limit, bps)
            && size > max
        {
            std::fs::remove_file(&tmp)?;
            bps = Some((rate as f64 * (max as f64 / size as f64) * 0.85) as u64);
            continue;
        }
        if let Some(tx) = tx {
            let _ = tx.try_send(ExportProgress {
                fraction: 0.98,
                speed: String::new(),
                stage: "Verifying...".into(),
            });
        }
        let (count, _) = crate::verify::verify_export_basic_cancellable(
            ffprobe,
            &tmp,
            plan.expected_frame_count,
            plan.expected_duration_us,
            true,
            cancel,
        )?;
        resembles(&tmp)?;
        publish_export(&tmp, dest, cancel)?;
        return Ok(ExportResult {
            output_path: dest.to_owned(),
            actual_mode: ExportMode::Full,
            frame_count: count,
            fallback_note: None,
        });
    }
    Err(ExportError::TargetTooSmall)
}
