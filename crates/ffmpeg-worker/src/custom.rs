//! Custom always decodes the selected interval. The FPS selector can discard
//! frames, never synthesize them. All attempts use the same range and filters.
use crate::executor::{
    ExportError, ExportProgress, ExportResult, format_us_seconds, publish_export,
    spawn_ffmpeg_with_progress, staging_dir,
};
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

pub(crate) fn configure(plan: &mut ExportPlan, s: CustomSettings, index: &FrameIndex) {
    let rate = reduced_rate(plan, s);
    let seg = &plan.segments[0];
    if let Some(fps) = rate {
        let ticks = index.time_base.as_f64() * fps as f64;
        let frames = &index.entries[seg.start_frame..seg.end_frame_exclusive];
        let mut last = -1.;
        plan.expected_frame_count = frames
            .iter()
            .filter(|e| {
                let bucket = ((e.pts - frames[0].pts) as f64 * ticks + 0.00001).floor();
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
    let (crf, bpp) = match s.preset {
        Preset::High => (17, 0.17),
        Preset::Medium => (23, 0.09),
        Preset::Low => (30, 0.04),
        Preset::Target => (20, 0.11),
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
    plan.video_encoder = Some("libx264".into());
    plan.container = "mp4".into();
    plan.encoder_args = vec!["-crf".into(), crf.to_string()];
    for stream in &mut plan.streams {
        stream.action = StreamAction::Reencode {
            encoder: if stream.kind == "video" {
                "libx264"
            } else {
                stream.map_spec = "0:a:0?".into();
                "aac"
            }
            .into(),
        };
    }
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
    let work = staging_dir(dest)?;
    let tmp = work.path().join("clip.mp4");
    let seg = &plan.segments[0];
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
    let start = seg.start_us;
    let epsilon = (start - seg.seek_us).clamp(0, 1000);
    let mut vf = format!(
        "trim=start={:.6}:end={:.6},setpts=PTS-STARTPTS",
        (start - epsilon) as f64 / 1e6,
        (seg.end_us - epsilon) as f64 / 1e6
    );
    if let Some(fps) = reduced_rate(plan, s) {
        let last = seg.end_frame_exclusive - 1;
        let span = index.entries[last].pts - index.entries[seg.start_frame].pts;
        let bucket =
            (span as f64 * (index.time_base.as_f64() * fps as f64) + 0.00001).floor() as i64;
        // Keep IN and, when there is a second output sample, make the final
        // bucket show OUT. Never extend the selection to fill an empty bucket.
        let n = last - seg.start_frame;
        vf.push_str(&format!(",select='eq(n,0)+if(gte(floor(t*{fps}+0.00001),{bucket}),eq(n,{n})*gt({bucket},0),gt(floor(t*{fps}+0.00001),floor(prev_selected_t*{fps}+0.00001)))',settb=AVTB,setpts='round(floor(T*{fps}+0.00001)/({fps}*TB))'"));
    }
    vf.push_str(&format!(",scale={w}:{h}:flags=lanczos"));
    let seek = format_us_seconds(
        seg.keyframe_seek_us - probe.and_then(|p| p.start_time_us).unwrap_or_default(),
    );
    let mut base: Vec<OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-n",
        "-progress",
        "pipe:1",
        "-copyts",
        "-ss",
        &seek,
        "-i",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    base.push(media_index::safe_input_arg(input));
    base.extend(
        [
            "-map",
            "0:v:0",
            "-vf",
            &vf,
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:1000000",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-threads",
            "4",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ]
        .map(OsString::from),
    );
    if audio {
        let af = format!(
            "atrim=start={:.6}:end={:.6},asetpts=PTS-({:.6})/TB",
            start as f64 / 1e6,
            seg.end_us as f64 / 1e6,
            start as f64 / 1e6
        );
        base.extend(
            [
                "-map", "0:a:0", "-af", &af, "-c:a", "aac", "-b:a", "128k", "-ac", "2",
            ]
            .map(OsString::from),
        );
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
                "-maxrate".into(),
                rate.to_string().into(),
                "-bufsize".into(),
                (rate / 2).to_string().into(),
            ] as [OsString; 6]);
        } else {
            args.extend(plan.encoder_args.iter().map(OsString::from));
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
        let count = crate::verify::verify_export_basic_cancellable(
            ffprobe,
            &tmp,
            plan.expected_frame_count,
            plan.expected_duration_us,
            true,
            cancel,
        )?;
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
