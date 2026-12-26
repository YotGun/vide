//! Exports of MP4 and MOV files put together in this process instead of by FFmpeg
//! (see [`media_index::mp4_cut`]).
//!
//! Starting FFmpeg and FFprobe over and over took nearly all the time of a cut: the copy itself is
//! one read and one write. FFmpeg is only needed for frames that have to be encoded again, which
//! are never more than the ones before the first keyframe, and for the sound of joined parts.
//!
//! Copied packets are compared with the source byte for byte, so their pictures don't have to be
//! decoded and looked at. Encoded frames must have the source's exact times and look like its
//! pictures.
use crate::executor::{
    ExportError, ExportProgress, download, format_us_seconds, from_keyframe, hwdec_args,
    push_color_and_pixfmt_args, push_hdr_args, report, run_cmd_cancellable, run_ffmpeg,
    stays_on_gpu,
};
use crate::join::{plan_has_audio, run_pool, write_audio};
use crate::parts::PartCache;
use crate::planner::compute_eps_us;
use crate::verify::{
    CMP_H, CMP_W, clean_decode, decode_source_frame, joined_seek, map_cmd_err,
    normalized_similarity, verify_header,
};
use crossbeam_channel::Sender;
use media_core::{ExportMode, ExportPlan, ExportSegment, FileFingerprint, FrameIndex, SegmentKind};
use media_index::mp4_cut::{Audio, Cut, CutError, Part, Plan, clean_end, encoder_hints};
use std::ffi::OsString;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use tempfile::TempDir;

/// Pictures compared in every encoded part, besides the first and the last.
const LOOKS: usize = 16;

/// The size of one of them, as RGB.
const LOOK_BYTES: usize = (CMP_W * CMP_H * 3) as usize;

/// Encoded H.264 frames played to get to the copied ones after them, when that change is looked
/// at. They begin with a keyframe of their own, or it would take all frames of the part.
const RUN_UP: usize = 8;

/// Encodes to run at once. A graphics card has no more encoders, and one of x264 keeps most
/// processors busy.
const ENCODES: usize = 3;

/// Files in the folder of a part (see [`PartCache`]): encoded frames, the pictures their encoder
/// got, or sound.
const VIDEO: &str = "video.mp4";
const PICTURES: &str = "pictures.rgb";
const SOUND: &str = "sound.mp4";

/// What every step of an export needs to know.
#[derive(Clone, Copy)]
pub(crate) struct Job<'a> {
    pub ffmpeg: &'a Path,
    pub ffprobe: &'a Path,
    pub input: &'a Path,
    pub plan: &'a ExportPlan,
    pub index: &'a FrameIndex,
    pub cancel: &'a AtomicBool,
}

/// Everything that goes into a clip.
struct Clip {
    segments: Vec<ExportSegment>,
    /// The folders of the segments that had to be encoded.
    encoded: Vec<Option<Arc<TempDir>>>,
    shown: Range<usize>,
    sound: Option<Arc<TempDir>>,
}

/// Export without FFmpeg's muxers. Returns the number of frames of the finished and checked file.
/// After any error but a cancellation, FFmpeg may still manage.
pub(crate) fn run(
    job: Job,
    cache: &PartCache,
    tmp_out: &Path,
    tx: Option<&Sender<ExportProgress>>,
) -> Result<usize, ExportError> {
    let clip = gather(job, cache, &|done, stage| {
        report(tx, 0.02 + 0.76 * done, "", stage)
    })?;
    write(job, &clip, tmp_out, tx)
}

/// Have everything encoded that the clip needs, except for the copied packets.
pub(crate) fn prepare(job: Job, cache: &PartCache) -> Result<(), ExportError> {
    gather(job, cache, &|_, _| {}).map(drop)
}

pub(crate) fn encoded(segment: &ExportSegment) -> bool {
    segment.kind == SegmentKind::Reencode
}

fn failed(what: &str) -> ExportError {
    ExportError::VerificationFailed(what.into())
}

/// `on_progress` gets the finished fraction and what is being done.
fn gather(
    job: Job,
    cache: &PartCache,
    on_progress: &(dyn Fn(f32, &str) + Sync),
) -> Result<Clip, ExportError> {
    let fitted;
    let plan = if is_h264(job.plan) && job.plan.mode == ExportMode::Smart {
        fitted = fit_h264(job.input, job.plan, job.index)?;
        &fitted
    } else {
        job.plan
    };
    let job = Job { plan, ..job };
    let segments = &plan.segments;
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
        return Err(failed("nothing to export"));
    };
    let shown = match plan.edit_list {
        Some((skip, count)) => first.start_frame + skip..first.start_frame + skip + count,
        None => first.start_frame..last.end_frame_exclusive,
    };

    // What to encode: numbers of segments, and `None` for the sound. Longest first.
    let mut work: Vec<Option<usize>> = (0..segments.len())
        .filter(|&i| encoded(&segments[i]))
        .map(Some)
        .collect();
    work.sort_by_key(|i| i.map(|i| std::cmp::Reverse(frames_of(&segments[i]).len())));
    let frames: usize = work
        .iter()
        .flatten()
        .map(|&i| frames_of(&segments[i]).len())
        .sum();
    let joined = !plan.spans.is_empty();
    if joined && plan_has_audio(plan) {
        work.insert(0, None);
    }
    if !work.is_empty() {
        can_be_cut(job, &shown, joined)?;
    }

    let stage = match &plan.video_encoder {
        Some(encoder) if frames > 0 => format!("Encoding {frames} frames ({encoder})..."),
        _ => "Encoding audio...".into(),
    };
    // A second of sound takes about as long as a few frames.
    let cost = |piece: &Option<usize>| match piece {
        Some(i) => frames_of(&segments[*i]).len() as f32,
        None => plan.expected_duration_us as f32 / 2e5,
    };
    let total: f32 = work.iter().map(cost).sum();
    let done = Mutex::new(vec![0.0; work.len()]);
    let folders: Vec<OnceLock<Arc<TempDir>>> = work.iter().map(|_| OnceLock::new()).collect();
    let file = FileFingerprint::from_path(job.input)?;
    run_pool(&work, ENCODES, |n, piece| {
        let on_progress = |fraction: f32| {
            let sum: f32 = {
                let mut done = done.lock().unwrap();
                done[n] = fraction * cost(piece);
                done.iter().sum()
            };
            on_progress(sum / total.max(1.0), &stage);
        };
        let folder = match *piece {
            Some(i) => {
                let segment = &segments[i];
                let encoder = (&plan.video_encoder, &plan.encoder_args, plan.mode);
                let key = (job.input, file, frames_of(segment), encoder);
                let key = format!("{key:?} {}", plan.hardware_decode);
                cache.get(&key, job.cancel, &on_progress, |folder, on_progress| {
                    encode_and_compare(job, segment, folder, on_progress)
                })?
            }
            None => {
                let spans: Vec<_> = plan.spans.iter().map(|s| (s.start_us, s.end_us)).collect();
                let key = format!("{:?}", (job.input, file, spans));
                cache.get(&key, job.cancel, &on_progress, |folder, on_progress| {
                    let out = folder.join(SOUND);
                    write_audio(job.ffmpeg, job.input, &out, plan, job.cancel, &|done, _| {
                        on_progress(done)
                    })
                })?
            }
        };
        let _ = folders[n].set(folder);
        Ok(())
    })?;

    let mut clip = Clip {
        segments: segments.clone(),
        encoded: vec![None; segments.len()],
        shown,
        sound: None,
    };
    for (piece, folder) in work.iter().zip(folders) {
        match piece {
            Some(i) => clip.encoded[*i] = folder.into_inner(),
            None => clip.sound = folder.into_inner(),
        }
    }
    Ok(clip)
}

pub(crate) fn frames_of(segment: &ExportSegment) -> Range<usize> {
    segment.start_frame..segment.end_frame_exclusive
}

/// See whether the file can be cut at all, before anything is encoded for it.
fn can_be_cut(job: Job, shown: &Range<usize>, joined: bool) -> Result<(), ExportError> {
    let copied = |frames| Part {
        frames,
        encoded: None,
    };
    let mut parts: Vec<Part> = job
        .plan
        .segments
        .iter()
        .filter(|s| !encoded(s))
        .map(|s| copied(frames_of(s)))
        .collect();
    if parts.is_empty() {
        let from = job.index.last_keyframe_at_or_before(shown.start);
        let end = job.index.first_keyframe_at_or_after(shown.end);
        parts.push(copied(from.unwrap_or(0)..end.unwrap_or(job.index.len())));
    }
    Plan::new(&Cut {
        source: job.input,
        index: job.index,
        parts: &parts,
        shown: parts[0].frames.start..parts[parts.len() - 1].frames.end,
        audio: if joined { Audio::None } else { Audio::Source },
    })
    .map_err(cut_error)?;
    Ok(())
}

pub(crate) fn is_h264(plan: &ExportPlan) -> bool {
    let video = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    video.is_some_and(|v| v.codec_name == "h264")
}

/// Make the encoded and copied parts of an H.264 smart render fit together.
///
/// Both kinds of packets share one track, so the encoder must number its parameter sets differently
/// than the source, and name the range of its samples if the source does. And the planner doesn't
/// know in which order frames are decoded: it plans to encode everything after the last keyframe,
/// but only the few frames at the very end need it.
fn fit_h264(
    input: &Path,
    plan: &ExportPlan,
    index: &FrameIndex,
) -> Result<ExportPlan, ExportError> {
    let hints = encoder_hints(input).map_err(cut_error)?;
    let mut plan = plan.clone();
    for arg in &mut plan.encoder_args {
        if arg == "stitchable=1" {
            arg.push_str(&format!(":sps-id={}", hints.parameter_set));
            // x264 names the range along with the kind of video.
            if hints.ranged {
                arg.push_str(":videoformat=component");
            }
        }
    }
    if !index.has_reordering {
        plan.encoder_args.extend(["-bf".into(), "0".into()]);
        return Ok(plan);
    }
    let us = |frame: usize| index.timestamp(frame).map(|t| t.to_micros());
    let mut segments: Vec<ExportSegment> = Vec::with_capacity(plan.segments.len());
    for mut tail in std::mem::take(&mut plan.segments) {
        if let Some(copy) = segments.last_mut()
            && (copy.kind, tail.kind) == (SegmentKind::Copy, SegmentKind::Reencode)
            && copy.end_frame_exclusive == tail.start_frame
        {
            let end = clean_end(input, copy.start_frame, tail.end_frame_exclusive);
            let end = end.map_err(cut_error)?;
            if end >= tail.end_frame_exclusive {
                copy.end_frame_exclusive = tail.end_frame_exclusive;
                copy.end_us = tail.end_us;
                continue;
            }
            if end > tail.start_frame
                && let Some(start) = us(end)
            {
                (copy.end_frame_exclusive, copy.end_us) = (end, start);
                (tail.start_frame, tail.start_us) = (end, start);
                tail.seek_us = start - compute_eps_us(index, end, end);
                tail.duration_us = (tail.end_us - tail.seek_us).max(1);
            }
        }
        segments.push(tail);
    }
    plan.segments = segments;
    Ok(plan)
}

fn cut_error(e: CutError) -> ExportError {
    match e {
        CutError::Cancelled => ExportError::Cancelled,
        CutError::Io(e) => ExportError::Io(e),
        e => ExportError::VerificationFailed(e.to_string()),
    }
}

fn join<T>(
    worker: std::thread::ScopedJoinHandle<'_, Result<T, ExportError>>,
) -> Result<T, ExportError> {
    worker
        .join()
        .unwrap_or_else(|_| Err(failed("a worker of the export failed")))
}

/// Write the clip and check it. FFmpeg and FFprobe have a look as well: they share no code with
/// the cutter.
fn write(
    job: Job,
    clip: &Clip,
    tmp_out: &Path,
    tx: Option<&Sender<ExportProgress>>,
) -> Result<usize, ExportError> {
    let parts: Vec<Part> = clip
        .segments
        .iter()
        .zip(&clip.encoded)
        .map(|(segment, folder)| Part {
            frames: frames_of(segment),
            encoded: folder.as_ref().map(|f| f.path().join(VIDEO)),
        })
        .collect();
    let sound: Option<PathBuf> = clip.sound.as_ref().map(|f| f.path().join(SOUND));
    let file = Plan::new(&Cut {
        source: job.input,
        index: job.index,
        parts: &parts,
        shown: clip.shown.clone(),
        audio: match &sound {
            Some(file) => Audio::File(file),
            None if job.plan.spans.is_empty() => Audio::Source,
            None => Audio::None,
        },
    })
    .map_err(cut_error)?;
    let from = if clip.encoded.iter().any(Option::is_some) {
        0.8
    } else {
        0.0
    };
    file.write(tmp_out, job.cancel, &|done| {
        report(tx, from + (0.9 - from) * done, "", "Copying streams...")
    })
    .map_err(cut_error)?;

    report(tx, 0.92, "", "Verifying...");
    std::thread::scope(|scope| {
        let header = scope.spawn(|| verify_header(job.ffprobe, tmp_out, job.plan, job.cancel));
        let starts: Vec<_> = starts_to_compare(job, clip)
            .into_iter()
            .map(|(i, at)| {
                scope.spawn(move || match &clip.encoded[i] {
                    Some(folder) => {
                        let first = clip.segments[i].start_frame;
                        let half = job.index.shorter_neighbor_interval_us(first) / 2;
                        compare(job, tmp_out, at - half, folder.path(), 1)
                    }
                    None => compare_change(job, tmp_out, clip, i, at),
                })
            })
            .collect();
        let frames = file.check(tmp_out, job.cancel).map_err(cut_error)?;
        join(header)?;
        starts.into_iter().try_for_each(join)?;
        Ok(frames)
    })
}

/// The parts of the finished file whose first pictures have to be looked at, and when they are
/// shown there.
///
/// Every packet is checked already, and AV1 decoders find all they need in it. H.264 packets
/// refer to parameter sets that the file has only once, for both kinds of parts, so the first
/// part of either kind is of interest, and how a decoder gets there from the other one.
fn starts_to_compare(job: Job, clip: &Clip) -> Vec<(usize, i64)> {
    let mut starts = Vec::new();
    let mut at = 0;
    let mut seen = [false; 2];
    let mut before = None;
    for (i, segment) in clip.segments.iter().enumerate() {
        let this = encoded(segment);
        let first = i == 0 && this;
        if first || is_h264(job.plan) && before == Some(!this) && !seen[usize::from(this)] {
            seen[usize::from(this)] = true;
            starts.push((i, at));
        }
        before = Some(this);
        at += segment.end_us - segment.start_us;
    }
    starts
}

fn alike(source: &[u8], output: &[u8], what: impl Fn() -> String) -> Result<(), ExportError> {
    let similarity = normalized_similarity(source, output);
    if similarity >= 0.97 {
        return Ok(());
    }
    Err(ExportError::VerificationFailed(format!(
        "{} does not match the source (similarity {similarity:.4})",
        what()
    )))
}

/// Options that pick the frames of an encoded part to compare, fetch them and make them small, and
/// how many that are.
fn looks(fetch: &str, frames: usize) -> (String, usize) {
    let last = frames.saturating_sub(1);
    let step = (last / LOOKS).max(1);
    let filters =
        format!("select='not(mod(n,{step}))+eq(n,{last})',{fetch}scale={CMP_W}:{CMP_H}:flags=area");
    (filters, last.div_ceil(step) + 1)
}

/// Make the encoded part `segment` in `folder`.
fn encode_and_compare(
    job: Job,
    segment: &ExportSegment,
    folder: &Path,
    on_progress: &dyn Fn(f32),
) -> Result<(), ExportError> {
    std::thread::scope(|scope| {
        // Found and decoded apart from the encode, on the processor: neither its times nor its
        // pictures tell when it is off by a frame.
        let (keyframe, start) = (segment.keyframe_seek_us, segment.seek_us);
        let source = scope.spawn(move || {
            decode_source_frame(job.ffmpeg, job.input, job.plan, keyframe, start, job.cancel)
        });
        encode(job, segment, folder, on_progress)?;
        let pictures = std::fs::read(folder.join(PICTURES))?;
        let first = pictures.get(..LOOK_BYTES).unwrap_or_default();
        alike(&join(source)?, first, || "first encoded frame".into())?;
        let frames = frames_of(segment).len();
        compare(job, &folder.join(VIDEO), 0, folder, frames)
    })
}

/// Encode the frames of one part again, at exactly the times they had. The pictures the encoder
/// got are saved next to it, small, for [`compare`].
fn encode(
    job: Job,
    part: &ExportSegment,
    folder: &Path,
    on_progress: &dyn Fn(f32),
) -> Result<(), ExportError> {
    let plan = job.plan;
    let video = plan.probe.as_ref().and_then(|p| p.video.as_ref());
    let video = video.ok_or_else(|| failed("no video"))?;
    let encoder = plan.video_encoder.as_deref().unwrap_or("libx264");
    let count = frames_of(part).len();
    // An encoder on the GPU takes the pictures there, and only the ones to compare are fetched.
    let on_gpu = stays_on_gpu(plan);
    let (all, some) = if on_gpu {
        (String::new(), download(plan))
    } else {
        (download(plan), String::new())
    };
    let (looks, look_count) = looks(&some, count);
    let (source, start) = from_keyframe(plan, job.input, part.keyframe_seek_us, part.seek_us);

    // Frames are encoded as they are stored. The copied packets around them are not turned either.
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-progress", "pipe:1"]
        .map(OsString::from)
        .to_vec();
    args.push("-noautorotate".into());
    args.extend(hwdec_args(plan));
    args.extend(source);
    let graph = format!("[0:v:0]trim=start={start},{all}split[all][some];[some]{looks}[looks]");
    args.extend(["-filter_complex".into(), graph.into()]);
    args.extend(["-map", "[all]", "-fps_mode", "passthrough", "-frames:v"].map(OsString::from));
    args.extend([count.to_string().into(), "-c:v".into(), encoder.into()]);
    args.extend(plan.encoder_args.iter().map(OsString::from));
    let strict_profile = plan.mode == ExportMode::Smart;
    if strict_profile && is_h264(plan) && count > RUN_UP {
        let frame = count - RUN_UP;
        args.extend([
            "-force_key_frames".into(),
            format!("expr:eq(n,{frame})").into(),
        ]);
    }
    push_color_and_pixfmt_args(&mut args, video, on_gpu, strict_profile);
    push_hdr_args(&mut args, encoder, video);
    // FFmpeg numbers the levels of AV1 like the stream does. SVT-AV1 finds the lowest by itself.
    if let Some(level @ 0..=23) = video.level
        && matches!(encoder, "av1_amf" | "av1_nvenc")
    {
        args.extend(["-level".into(), level.to_string().into()]);
    }
    let scale = video.time_base.den.to_string();
    args.extend(["-enc_time_base".into(), format!("1:{scale}").into()]);
    args.extend(["-video_track_timescale".into(), scale.into()]);
    args.extend(["-avoid_negative_ts", "make_zero", "-f", "mp4"].map(OsString::from));
    args.push(folder.join(VIDEO).into());
    args.extend(["-map", "[looks]", "-fps_mode", "passthrough", "-frames:v"].map(OsString::from));
    args.push(look_count.to_string().into());
    args.extend(["-f", "rawvideo", "-pix_fmt", "rgb24"].map(OsString::from));
    args.push(folder.join(PICTURES).into());

    let length = part.duration_us.max(1);
    run_ffmpeg(job.ffmpeg, &args, length, job.cancel, &|done, _| {
        on_progress(done)
    })
}

/// Decode `frames` frames of `video` from `us` on and compare them with the pictures the encoder
/// got for the part in `folder`.
fn compare(
    job: Job,
    video: &Path,
    us: i64,
    folder: &Path,
    frames: usize,
) -> Result<(), ExportError> {
    // The processor has decoded a second of video before the GPU has started.
    let on_gpu = frames > 60;
    let fetch = if on_gpu {
        download(job.plan)
    } else {
        String::new()
    };
    let (filters, count) = looks(&fetch, frames);
    let mut cmd = Command::new(job.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-noautorotate"]);
    if on_gpu {
        cmd.args(hwdec_args(job.plan));
    }
    if us > 0 {
        joined_seek(&mut cmd, us);
    }
    cmd.arg("-i")
        .arg(video)
        .args(["-map", "0:v:0", "-vf", &filters, "-fps_mode", "passthrough"])
        .args(["-frames:v", &count.to_string(), "-f", "rawvideo"])
        .args(["-pix_fmt", "rgb24", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = run_cmd_cancellable(&mut cmd, job.cancel).map_err(map_cmd_err)?;
    clean_decode(&out)?;
    let source = std::fs::read(folder.join(PICTURES))?;
    let wanted = count * LOOK_BYTES;
    if source.len() < wanted || out.stdout.len() != wanted {
        return Err(failed(
            "the encoded frames could not be compared with the source",
        ));
    }
    let (source, _) = source.as_chunks::<LOOK_BYTES>();
    let (output, _) = out.stdout.as_chunks::<LOOK_BYTES>();
    let pairs = source.iter().zip(output);
    for (i, (source, output)) in pairs.enumerate() {
        alike(source, output, || {
            format!("encoded picture {} of {count}", i + 1)
        })?;
    }
    Ok(())
}

/// Play `video` from the last encoded frames into the copied part number `i`, which starts at `at`.
/// No picture may get lost where the decoder changes to the other parameter sets, and the first
/// copied one must be the source's.
fn compare_change(
    job: Job,
    video: &Path,
    clip: &Clip,
    i: usize,
    at: i64,
) -> Result<(), ExportError> {
    let (before, copy) = (&clip.segments[i - 1], &clip.segments[i]);
    let frames = RUN_UP.min(frames_of(before).len());
    let first = before.end_frame_exclusive - frames;
    let start = job.index.timestamp(first).map(|t| t.to_micros());
    let run_up = before.end_us - start.ok_or_else(|| failed("a frame outside the source"))?;
    let interval = |frame| job.index.shorter_neighbor_interval_us(frame);
    let quarter = interval(first).min(interval(copy.start_frame)) / 4;
    // The seek has to go to just inside the keyframe, which then lies before the time it asked for.
    const ORIGIN_US: i64 = 1_000_000;
    let end = format_us_seconds(ORIGIN_US + run_up);

    let mut cmd = Command::new(job.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-noautorotate"]);
    cmd.args(["-noaccurate_seek", "-itsoffset"]);
    cmd.arg(format_us_seconds(ORIGIN_US));
    joined_seek(&mut cmd, at - run_up + quarter);
    cmd.arg("-i")
        .arg(video)
        .args(["-map", "0:v:0", "-fps_mode", "passthrough"])
        .arg("-vf")
        .arg(format!("trim=end={end},scale={CMP_W}:{CMP_H}:flags=area"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (source, out) = std::thread::scope(|scope| {
        let source = scope.spawn(|| {
            // A copy seeks to just after its first frame. Decoding it starts as long before.
            let (keyframe, target) = (copy.keyframe_seek_us, 2 * copy.start_us - copy.seek_us);
            decode_source_frame(
                job.ffmpeg, job.input, job.plan, keyframe, target, job.cancel,
            )
        });
        let out = run_cmd_cancellable(&mut cmd, job.cancel).map_err(map_cmd_err)?;
        Ok::<_, ExportError>((join(source)?, out))
    })?;
    clean_decode(&out)?;
    if out.stdout.len() != (frames + 1) * LOOK_BYTES {
        return Err(failed("pictures get lost where the copied part starts"));
    }
    let shown = &out.stdout[(frames - 1) * LOOK_BYTES..];
    let (last, copied) = shown.split_at(LOOK_BYTES);
    if let Some(folder) = &clip.encoded[i - 1] {
        let pictures = std::fs::read(folder.path().join(PICTURES))?;
        let from = pictures.len().saturating_sub(LOOK_BYTES);
        alike(&pictures[from..], last, || "last encoded frame".into())?;
    }
    alike(&source, copied, || "first copied frame".into())
}

#[cfg(test)]
mod tests {
    /// The frames that `select` picks, by the same rule.
    fn picked(frames: usize) -> Vec<usize> {
        let last = frames - 1;
        let step = (last / super::LOOKS).max(1);
        (0..frames)
            .filter(|n| n % step == 0 || *n == last)
            .collect()
    }

    #[test]
    fn the_first_and_last_encoded_frame_are_always_compared() {
        for frames in [1, 2, 15, 16, 17, 18, 33, 125, 249, 250, 1000] {
            let picked = picked(frames);
            assert_eq!(picked.len(), super::looks("", frames).1);
            assert_eq!((picked[0], picked[picked.len() - 1]), (0, frames - 1));
            assert!(
                picked.len() <= 2 * super::LOOKS + 1,
                "{frames}: {}",
                picked.len()
            );
        }
    }
}
