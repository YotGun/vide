//! Exports of several kept parts of one file as one clip.
//!
//! Video is written part by part (packets copied where the codec allows it, encoded where not)
//! into intermediates that are then joined without touching them again. Audio can't be copied
//! across a cut without a gap or a click, so every part is decoded to exactly its own length,
//! faded for 5 ms at each join, and encoded once for the whole clip.
use crate::encoders::{fast_encoder, is_hardware_encoder, pick_encoder};
use crate::executor::{
    ExportError, ExportProgress, ExportResult, execute_export, execute_export_spans,
    format_us_seconds, input_seek_arg, keyframe_seek_point, render_segment, report,
    run_cmd_cancellable, run_ffmpeg, run_plan_once, staging_dir,
};
use crate::native::encoded;
use crate::parts::PartCache;
use crate::planner::{
    audio_bytes_for, has_audio, muxed_size, plan_export, plan_export_force_full, rate_label,
    smart_video_bytes,
};
use crossbeam_channel::Sender;
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, ExportPlan, FrameIndex,
    FrameRef, MediaProbeInfo, NATIVE_AUDIO_BITRATE, RequestedExportMode, SegmentKind, SpanPlan,
    StreamAction, TrimSelection,
};
use media_index::safe_input_arg;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

/// Custom and GIF exports decode every part in one filter graph, with one decoder open per part.
/// More parts than this go through an intermediate file instead.
pub(crate) const MAX_DIRECT_SPANS: usize = 8;

/// Fade on both sides of a join, short enough to be inaudible and long enough to stop a click.
const FADE_US: i64 = 5_000;

pub(crate) fn cores() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// FFmpeg processes to run at once when they mostly wait on the disk.
pub(crate) fn io_workers() -> usize {
    (cores() / 2).clamp(2, 6)
}

/// Run `job` over every item on `workers` threads. The first error stops new items.
pub(crate) fn run_pool<T: Sync>(
    items: &[T],
    workers: usize,
    job: impl Fn(usize, &T) -> Result<(), ExportError> + Sync,
) -> Result<(), ExportError> {
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(items.len()) {
            scope.spawn(|| {
                while failed.lock().unwrap().is_none() {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    if let Err(e) = job(i, item) {
                        failed.lock().unwrap().get_or_insert(e);
                    }
                }
            });
        }
    });
    failed.into_inner().unwrap().map_or(Ok(()), Err)
}

/// Sort parts and merge the ones that touch or overlap.
pub fn merge_spans(spans: &[TrimSelection]) -> Vec<TrimSelection> {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|s| (s.in_frame.index, s.out_frame.index));
    let mut out: Vec<TrimSelection> = Vec::with_capacity(sorted.len());
    for s in sorted {
        match out.last_mut() {
            Some(prev) if s.in_frame.index <= prev.out_frame.index + 1 => {
                if s.out_frame.index > prev.out_frame.index {
                    prev.out_frame = s.out_frame;
                    prev.out_exclusive = s.out_exclusive;
                }
            }
            _ => out.push(s),
        }
    }
    out
}

/// Plan one clip from one or more parts. A single part plans exactly like [`plan_export`].
#[allow(clippy::too_many_arguments)]
pub fn plan_export_spans(
    spans: &[TrimSelection],
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
    force_full: bool,
) -> ExportPlan {
    let spans = merge_spans(spans);
    // An edit list hides frames at the ends of one copy; it can't express a join.
    let options = ExportOptions {
        edit_list: options.edit_list && spans.len() == 1,
        ..options.clone()
    };
    let plan_one = |s: &TrimSelection, full: bool| {
        let plan = if full {
            plan_export_force_full
        } else {
            plan_export
        };
        plan(
            s,
            index,
            probe,
            &options,
            capabilities,
            encoders,
            available_hw,
        )
    };
    if let [one] = spans.as_slice() {
        return plan_one(one, force_full);
    }

    let codec = probe
        .and_then(|p| p.video.as_ref())
        .map_or("h264", |v| v.codec_name.as_str());
    let mut parts: Vec<ExportPlan> = spans.iter().map(|s| plan_one(s, force_full)).collect();
    let native = options.requested_mode == RequestedExportMode::Native;
    let mut smart = false;
    if native && !force_full && parts.iter().any(|p| p.mode != ExportMode::Full) {
        // FFmpeg joins copied packets with encoded ones only for H.264. A part inside one GOP is
        // just a part that is all edge.
        let edges = parts.iter().flat_map(|p| &p.segments).any(encoded);
        let cap = capabilities.lookup(codec);
        let ffmpeg = cap.is_some_and(|c| c.smart_render && c.name == "h264");
        smart = !edges || ffmpeg || parts.iter().all(|p| p.in_process);
        if !smart {
            parts = spans.iter().map(|s| plan_one(s, true)).collect();
        }
    }

    let mut out_us = 0;
    let mut first_segment = 0;
    let mut layout = Vec::with_capacity(parts.len());
    for (s, p) in spans.iter().zip(&parts) {
        let (a, b) = (s.in_frame.index, s.out_frame.index);
        layout.push(SpanPlan {
            first_segment,
            segments: p.segments.len(),
            start_us: s.in_frame.ts.to_micros(),
            end_us: s.out_exclusive.to_micros(),
            out_us,
            frames: s.frame_count(),
            verify_seek_us: p.verify_seek_us,
            half_frame_us: index
                .shorter_neighbor_interval_us(a)
                .min(index.shorter_neighbor_interval_us(b))
                .max(200)
                / 2,
            last_us: s.out_frame.ts.to_micros(),
        });
        first_segment += p.segments.len();
        out_us += s.duration_us();
    }

    let mut plan = parts[0].clone();
    plan.segments = parts.iter().flat_map(|p| p.segments.clone()).collect();
    plan.expected_frame_count = parts.iter().map(|p| p.expected_frame_count).sum();
    plan.expected_duration_us = out_us;
    plan.verify_seek_us = [
        parts[0].verify_seek_us[0],
        parts[parts.len() - 1].verify_seek_us[1],
    ];
    plan.spans = layout;
    plan.in_process = parts.iter().all(|p| p.in_process);
    let n = spans.len();
    if let RequestedExportMode::Custom(settings) = options.requested_mode {
        let hardware = settings
            .fast
            .then(|| fast_encoder(encoders, available_hw))
            .flatten();
        crate::custom::configure(&mut plan, settings, index, hardware);
        return plan;
    }
    if options.requested_mode == RequestedExportMode::Gif {
        plan.estimated_size_bytes = parts.iter().map(|p| p.estimated_size_bytes).sum();
        return plan;
    }

    if smart {
        let (enc, args) = pick_encoder(encoders, codec, available_hw, true);
        let edges = plan.segments.iter().any(encoded);
        plan.mode = ExportMode::Smart;
        plan.ui_label = if edges {
            format!("SMART RENDER / {} EDGES / {n} SEGMENTS", rate_label(&args))
        } else {
            format!("LOSSLESS VIDEO COPY / {n} SEGMENTS")
        };
        for stream in plan.streams.iter_mut().filter(|s| s.kind == "video") {
            stream.action = if edges {
                StreamAction::Reencode {
                    encoder: format!("smart ({enc} + copy)"),
                }
            } else {
                StreamAction::Copy
            };
        }
        plan.video_encoder = Some(enc);
        plan.encoder_args = args;
    } else {
        plan.ui_label = format!("{} / {n} SEGMENTS", plan.ui_label);
    }
    let audio_encoder = audio_encoder(&plan.container);
    for stream in plan.streams.iter_mut().filter(|s| s.kind == "audio") {
        stream.action = StreamAction::Reencode {
            encoder: audio_encoder.into(),
        };
    }
    plan.estimated_size_bytes = smart_video_bytes(index, &plan.segments).map_or_else(
        || parts.iter().map(|p| p.estimated_size_bytes).sum(),
        |video| {
            muxed_size(
                video,
                audio_bytes_for(out_us as f64 / 1e6, probe, false)
                    * probe.map_or(1, |p| p.audio_streams.len().max(1)) as f64,
            )
        },
    );
    plan
}

fn audio_encoder(container: &str) -> &'static str {
    if container == "webm" {
        "libopus"
    } else {
        "aac"
    }
}

pub(crate) fn plan_has_audio(plan: &ExportPlan) -> bool {
    has_audio(plan.probe.as_ref()) && plan.streams.iter().any(|s| s.kind == "audio")
}

/// Encode all sound of the input number `input`, with the tags it has in the input `source`.
fn audio_args(plan: &ExportPlan, input: usize, source: usize) -> Vec<OsString> {
    let mut args = vec!["-map".into(), format!("{input}:a").into(), "-c:a".into()];
    args.push(audio_encoder(&plan.container).into());
    args.extend(["-b:a", NATIVE_AUDIO_BITRATE].map(OsString::from));
    let tracks = plan.probe.as_ref().map_or(1, |p| p.audio_streams.len());
    for t in 0..tracks {
        args.push(format!("-map_metadata:s:a:{t}").into());
        args.push(format!("{source}:s:a:{t}").into());
        if let Some(a) = plan.probe.as_ref().and_then(|p| p.audio_streams.get(t)) {
            args.push(format!("-disposition:a:{t}").into());
            args.push(if a.is_default { "default" } else { "0" }.into());
        }
    }
    args
}

/// The sound of a joined clip as an MP4 of its own.
pub(crate) fn write_audio(
    ffmpeg: &Path,
    input: &Path,
    out: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32, &str),
) -> Result<(), ExportError> {
    // Uncompressed on the way there.
    let work = tempfile::Builder::new()
        .prefix("audio-")
        .tempdir_in(out.parent().unwrap_or(Path::new(".")))?;
    run_pool(&plan.spans, io_workers(), |i, _| {
        audio_parts(
            ffmpeg,
            input,
            work.path(),
            plan,
            "0:a",
            i,
            cancel,
            &|_, _| {},
        )
    })?;
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-progress", "pipe:1"]
        .map(OsString::from)
        .to_vec();
    args.extend(["-f", "concat", "-safe", "0", "-i"].map(OsString::from));
    args.push(write_audio_list(work.path(), plan)?.into());
    args.extend(["-i".into(), safe_input_arg(input)]);
    args.extend(audio_args(plan, 0, 1));
    args.extend(["-map_chapters", "-1", "-f", "mp4"].map(OsString::from));
    args.push(out.into());
    let total = plan.expected_duration_us.max(1);
    run_ffmpeg(ffmpeg, &args, total, cancel, on_progress)
}

/// Decode part `i`'s audio to exactly the length of its video.
#[allow(clippy::too_many_arguments)]
pub(crate) fn audio_parts(
    ffmpeg: &Path,
    input: &Path,
    work: &Path,
    plan: &ExportPlan,
    map: &str,
    i: usize,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32, &str),
) -> Result<(), ExportError> {
    let span = &plan.spans[i];
    let len = span.end_us - span.start_us;
    let secs = |us: i64| format_us_seconds(us);
    // Audio that starts late or stops early in the source is silence here, never a shift.
    let mut filter = format!("aresample=async=1:first_pts=0,apad,atrim=end={}", secs(len));
    let fade = FADE_US.min(len / 2);
    if i > 0 {
        filter.push_str(&format!(",afade=t=in:d={}", secs(fade)));
    }
    if i + 1 < plan.spans.len() {
        filter.push_str(&format!(
            ",afade=t=out:st={}:d={}",
            secs(len - fade),
            secs(fade)
        ));
    }
    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-y",
        "-progress",
        "pipe:1",
        "-vn",
        "-sn",
        "-ss",
    ]
    .map(OsString::from)
    .to_vec();
    args.extend([
        input_seek_arg(plan, span.start_us),
        "-t".into(),
        secs(len).into(),
        "-i".into(),
        safe_input_arg(input),
        "-map".into(),
        map.into(),
        "-af".into(),
        filter.into(),
        "-c:a".into(),
        "pcm_s24le".into(),
        "-f".into(),
        "nut".into(),
        audio_file(work, i).into_os_string(),
    ]);
    run_ffmpeg(ffmpeg, &args, len.max(1), cancel, on_progress)
}

fn audio_file(work: &Path, i: usize) -> PathBuf {
    work.join(format!("audio_{i}.nut"))
}

fn write_concat(path: &Path, parts: impl Iterator<Item = (PathBuf, i64)>) -> std::io::Result<()> {
    let mut text = String::from("ffconcat version 1.0\n");
    for (p, us) in parts {
        // Only the name: the parts sit next to the list, and the folder may hold any character.
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        text.push_str(&format!(
            "file '{name}'\nduration {}\n",
            format_us_seconds(us)
        ));
    }
    std::fs::write(path, text)
}

pub(crate) fn write_audio_list(work: &Path, plan: &ExportPlan) -> std::io::Result<PathBuf> {
    let list = work.join("audio.ffconcat");
    write_concat(
        &list,
        plan.spans
            .iter()
            .enumerate()
            .map(|(i, s)| (audio_file(work, i), s.end_us - s.start_us)),
    )?;
    Ok(list)
}

enum Piece {
    Video(usize),
    Audio(usize),
}

/// Write a joined Smart or Full export to `tmp_out`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    ffmpeg: &Path,
    ffprobe: &Path,
    input: &Path,
    work: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let encoder = plan.video_encoder.as_deref().unwrap_or("libx264");
    let source_codec = plan
        .probe
        .as_ref()
        .and_then(|p| p.video.as_ref())
        .map_or("h264", |v| v.codec_name.as_str());
    let h264 = if plan.mode == ExportMode::Smart {
        source_codec == "h264"
    } else {
        encoder.contains("264")
    };
    // H.264 parts can carry different parameter sets, which only survive in band (MPEG-TS).
    // Everything else keeps its exact time base and codec data in NUT.
    let (format, ext) = if h264 {
        ("mpegts", "ts")
    } else {
        ("nut", "nut")
    };
    let segment_file = |i: usize| work.join(format!("seg_{i}.{ext}"));

    let audio = plan_has_audio(plan);
    let mut pieces: Vec<Piece> = (0..plan.segments.len()).map(Piece::Video).collect();
    if audio {
        pieces.extend((0..plan.spans.len()).map(Piece::Audio));
    }
    // An encode costs far more than a copy, and starting the long ones first keeps the last
    // worker from finishing alone.
    let cost = |p: &Piece| match *p {
        Piece::Video(i) => {
            let s = &plan.segments[i];
            let us = (s.end_us - s.start_us).max(1);
            if s.kind == SegmentKind::Reencode {
                us * 20
            } else {
                us
            }
        }
        Piece::Audio(i) => (plan.spans[i].end_us - plan.spans[i].start_us).max(1),
    };
    pieces.sort_by_key(|p| std::cmp::Reverse(cost(p)));
    let total: i64 = pieces.iter().map(cost).sum::<i64>().max(1);
    let workers = if plan.mode == ExportMode::Smart {
        io_workers()
    } else if is_hardware_encoder(encoder) {
        2
    } else {
        (cores() / 4).clamp(1, 3)
    };
    let stage = if plan.mode == ExportMode::Smart {
        "Smart rendering segments...".to_string()
    } else {
        format!("Encoding segments ({encoder})...")
    };
    let done = AtomicI64::new(0);
    run_pool(&pieces, workers, |_, piece| {
        let cost = cost(piece);
        let seen = AtomicI64::new(0);
        let on_progress = |local: f32, speed: &str| {
            let now = (local as f64 * cost as f64) as i64;
            let step = now - seen.swap(now, Ordering::Relaxed);
            let sum = done.fetch_add(step, Ordering::Relaxed) + step;
            report(tx, 0.02 + 0.8 * sum as f32 / total as f32, speed, &stage);
        };
        match *piece {
            Piece::Video(i) => render_segment(
                ffmpeg,
                input,
                plan,
                &plan.segments[i],
                &segment_file(i),
                format,
                cancel,
                &on_progress,
            )?,
            Piece::Audio(i) => {
                audio_parts(ffmpeg, input, work, plan, "0:a", i, cancel, &on_progress)?
            }
        }
        on_progress(1.0, "");
        Ok(())
    })?;

    let video_list = work.join("video.ffconcat");
    write_concat(
        &video_list,
        plan.segments
            .iter()
            .enumerate()
            .map(|(i, s)| (segment_file(i), s.end_us - s.start_us)),
    )?;

    if plan.container == "ts" && plan.mode == ExportMode::Smart {
        run_pool(&plan.spans, io_workers(), |i, span| {
            let range = span.first_segment..span.first_segment + span.segments;
            let list = work.join(format!("check_{i}.ffconcat"));
            write_concat(
                &list,
                range.clone().map(|k| {
                    let s = &plan.segments[k];
                    (segment_file(k), s.end_us - s.start_us)
                }),
            )?;
            let segments = &plan.segments[range];
            let head = segments
                .iter()
                .find(|s| s.kind == SegmentKind::Copy)
                .map_or(0, |c| c.start_frame - segments[0].start_frame);
            let frames = (head + 90).min(span.frames);
            crate::verify::decode_without_errors(ffmpeg, &list, 0, frames, cancel)
        })?;
    }

    let rotation = plan
        .probe
        .as_ref()
        .and_then(|p| p.video.as_ref())
        .map_or(0, |v| v.rotation);
    let audio_list = audio.then(|| write_audio_list(work, plan)).transpose()?;
    let chapters = write_chapters(ffprobe, input, work, plan, cancel)?;
    let mux = |legacy_rotate: bool| {
        let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-progress", "pipe:1"]
            .map(OsString::from)
            .to_vec();
        if rotation != 0 && !legacy_rotate {
            args.push("-display_rotation:v:0".into());
            args.push(rotation.to_string().into());
        }
        for list in std::iter::once(&video_list).chain(&audio_list) {
            args.extend(["-f", "concat", "-safe", "0", "-i"].map(OsString::from));
            args.push(list.into());
        }
        // The source again, for its tags only.
        let source = 1 + usize::from(audio);
        args.extend(["-i".into(), safe_input_arg(input)]);
        if let Some(c) = &chapters {
            args.extend(["-f".into(), "ffmetadata".into(), "-i".into(), c.into()]);
        }
        args.extend(["-map", "0:v:0", "-c:v", "copy", "-map_metadata"].map(OsString::from));
        args.push(source.to_string().into());
        args.push("-map_chapters".into());
        args.push(if chapters.is_some() {
            (source + 1).to_string().into()
        } else {
            "-1".into()
        });
        let mov = matches!(plan.container.as_str(), "mp4" | "m4v" | "mov");
        let hevc = if plan.mode == ExportMode::Smart {
            source_codec == "hevc"
        } else {
            encoder.contains("hevc") || encoder.contains("265")
        };
        if mov && hevc {
            args.extend(["-tag:v", "hvc1"].map(OsString::from));
        }
        if rotation != 0 && legacy_rotate {
            args.push("-metadata:s:v:0".into());
            args.push(format!("rotate={}", (-rotation).rem_euclid(360)).into());
        }
        if audio {
            args.extend(audio_args(plan, 1, source));
        }
        if mov {
            args.extend(["-movflags", "+faststart"].map(OsString::from));
        }
        args.push(tmp_out.into());
        run_ffmpeg(
            ffmpeg,
            &args,
            plan.expected_duration_us.max(1),
            cancel,
            &|local, speed| report(tx, 0.82 + 0.14 * local, speed, "Joining & muxing..."),
        )
    };
    match mux(false) {
        Err(ExportError::FfmpegFailed { stderr, .. })
            if rotation != 0 && stderr.contains("display_rotation") =>
        {
            mux(true)
        }
        other => other,
    }
}

/// The source's chapters moved to where they land in the joined clip. A chapter whose start was
/// removed begins with the next kept part, unless nothing of it is left.
fn write_chapters(
    ffprobe: &Path,
    input: &Path,
    work: &Path,
    plan: &ExportPlan,
    cancel: &AtomicBool,
) -> Result<Option<PathBuf>, ExportError> {
    let mut cmd = Command::new(ffprobe);
    cmd.args(["-v", "error", "-show_chapters", "-of", "json", "-i"])
        .arg(safe_input_arg(input))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = run_cmd_cancellable(&mut cmd, cancel)?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let source: Vec<(i64, i64, String)> = json["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let us = |k: &str| {
                let secs: f64 = c[k].as_str()?.parse().ok()?;
                Some((secs * 1e6).round() as i64)
            };
            let title = c["tags"]["title"].as_str().unwrap_or("").to_string();
            Some((us("start_time")?, us("end_time")?, title))
        })
        .collect();
    let kept = joined_chapters(&source, &plan.spans);
    if kept.is_empty() {
        return Ok(None);
    }
    let mut text = String::from(";FFMETADATA1\n");
    for (start, end, title) in kept {
        let mut escaped = String::new();
        for c in title.chars() {
            if matches!(c, '=' | ';' | '#' | '\\' | '\n') {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        text.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000000\nSTART={start}\nEND={end}\ntitle={escaped}\n"
        ));
    }
    let path = work.join("chapters.txt");
    std::fs::write(&path, text)?;
    Ok(Some(path))
}

fn joined_chapters(source: &[(i64, i64, String)], spans: &[SpanPlan]) -> Vec<(i64, i64, String)> {
    source
        .iter()
        .filter_map(|(start, end, title)| {
            let mut range: Option<(i64, i64)> = None;
            for s in spans {
                let (a, b) = ((*start).max(s.start_us), (*end).min(s.end_us));
                if a < b {
                    let (a, b) = (s.out_us + a - s.start_us, s.out_us + b - s.start_us);
                    range = Some((range.map_or(a, |r| r.0), b));
                }
            }
            range.map(|(a, b)| (a, b, title.clone()))
        })
        .collect()
}

/// Inputs and the start of a filter graph that yields the selected frames of every part back to
/// back from time 0. Append filters to the returned graph directly.
///
/// Each input seeks to the part's GOP keyframe and trims on source time after decoding, which is
/// exact on demuxers that don't land on a keyframe.
pub(crate) fn video_source(plan: &ExportPlan, input: &Path) -> (Vec<OsString>, String) {
    let mut args: Vec<OsString> = vec!["-copyts".into()];
    let mut graph = String::new();
    let mut out_us = 0;
    let n = plan.segments.len();
    for (i, seg) in plan.segments.iter().enumerate() {
        if n > 1 {
            args.extend(["-threads", "4"].map(OsString::from));
        }
        args.extend(crate::executor::hwdec_args(plan));
        let (options, seek) = keyframe_seek_point(plan, seg.keyframe_seek_us);
        args.extend(options);
        // Clips of several encoders, such as earlier smart renders, change their colour range or
        // the like midway. The filters would start again there and lose their place.
        args.extend(["-reinit_filter:v", "0"].map(OsString::from));
        args.extend([
            "-ss".into(),
            input_seek_arg(plan, seek),
            "-i".into(),
            safe_input_arg(input),
        ]);
        let eps = (seg.start_us - seg.seek_us).clamp(0, 1000);
        graph.push_str(&format!(
            "[{i}:v:0]trim=start={:.6}:end={:.6},setpts=PTS-STARTPTS",
            (seg.start_us - eps) as f64 / 1e6,
            (seg.end_us - eps) as f64 / 1e6
        ));
        if n > 1 {
            // Exact offsets instead of the concat filter's, which guesses each part's length
            // from its average frame rate.
            graph.push_str(&format!("+{:.6}/TB", out_us as f64 / 1e6));
        }
        // After the trim, so that nothing is fetched just to be dropped.
        graph.push(',');
        graph.push_str(&crate::executor::download(plan));
        if n > 1 {
            graph.push_str(&format!("null[j{i}];"));
        }
        out_us += seg.end_us - seg.start_us;
    }
    if n > 1 {
        for i in 0..n {
            graph.push_str(&format!("[j{i}]"));
        }
        graph.push_str(&format!("interleave=nb_inputs={n},"));
    }
    (args, graph)
}

/// Custom or GIF export of many parts: join them first, then export the joined file as one part.
/// H.264 joins by copying, anything else through a near-lossless H.264 intermediate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn via_mezzanine(
    ffmpeg: &Path,
    ffprobe: &Path,
    spans: &[TrimSelection],
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
    cache: &PartCache,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<ExportResult, ExportError> {
    let work = staging_dir(&options.output_path)?;
    let source = &spans[0].source_path;
    let video = probe.and_then(|p| p.video.as_ref());
    let copyable = video.is_none_or(|v| v.codec_name == "h264");
    let yuv = video
        .and_then(|v| v.pix_fmt.as_deref())
        .is_some_and(|f| f.starts_with("yuv"));
    let ext = if copyable || !yuv {
        crate::planner::pick_output_container(source, probe, None)
    } else {
        "mp4".into()
    };
    let native = ExportOptions {
        requested_mode: RequestedExportMode::Native,
        output_path: work.path().join(format!("joined.{ext}")),
        edit_list: false,
        hardware_decode: options.hardware_decode,
        gif: options.gif.clone(),
    };
    if copyable || !yuv {
        execute_export_spans(
            ffmpeg,
            ffprobe,
            spans,
            index,
            probe,
            &native,
            capabilities,
            encoders,
            available_hw,
            cache,
            tx,
            cancel,
        )?;
    } else {
        let mut plan = plan_export_spans(
            spans,
            index,
            probe,
            &native,
            capabilities,
            encoders,
            available_hw,
            true,
        );
        plan.container = ext;
        plan.video_encoder = Some("libx264".into());
        plan.encoder_args = ["-preset", "ultrafast", "-crf", "8"]
            .map(String::from)
            .to_vec();
        run_plan_once(
            ffmpeg,
            ffprobe,
            source,
            &native.output_path,
            &plan,
            index,
            cache,
            tx,
            cancel,
        )?;
    }
    let index_error = |e: media_index::IndexError| match e {
        media_index::IndexError::Cancelled => ExportError::Cancelled,
        e => ExportError::VerificationFailed(e.to_string()),
    };
    let joined = native.output_path;
    let probe =
        media_index::probe_media_cancellable(ffprobe, &joined, cancel).map_err(index_error)?;
    let index = media_index::build_frame_index(ffprobe, &joined, cancel).map_err(index_error)?;
    let last = index.len().saturating_sub(1);
    let (Some(first_ts), Some(last_ts), Some(out_exclusive)) = (
        index.timestamp(0),
        index.timestamp(last),
        index.exclusive_end(last),
    ) else {
        return Err(ExportError::VerificationFailed(
            "joined intermediate is empty".into(),
        ));
    };
    let whole = TrimSelection {
        fingerprint: media_core::FileFingerprint::from_path(&joined)?,
        source_path: joined,
        in_frame: FrameRef {
            index: 0,
            ts: first_ts,
        },
        out_frame: FrameRef {
            index: last,
            ts: last_ts,
        },
        out_exclusive,
    };
    execute_export(
        ffmpeg,
        ffprobe,
        &whole,
        &index,
        Some(&probe),
        options,
        capabilities,
        encoders,
        available_hw,
        tx,
        cancel,
    )
}

/// Seek values for checking every part of a joined output: the part's first and last frame.
pub(crate) fn output_seeks_us(span: &SpanPlan) -> [i64; 2] {
    [span.start_us, span.last_us]
        .map(|us| (span.out_us + us - span.start_us - span.half_frame_us).max(0))
}
