//! Animated GIF exports.
//!
//! Building the palette and dithering both run on one core in FFmpeg and take most of the time.
//! So the frames are decoded and scaled once into raw pixels, the palette is built from a quarter
//! of them, and the dithering is split over several processes. Dithering treats every frame on
//! its own and all parts share the palette, so the pictures are the same as from one process.
use crate::executor::{
    ExportError, ExportProgress, report, run_ffmpeg, spawn_ffmpeg_with_progress,
};
use crossbeam_channel::Sender;
use media_core::{ExportPlan, GifSettings};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Raw frames kept on disk at most. Longer or larger GIFs decode the source twice instead.
const MAX_RAW_BYTES: u64 = 1_500_000_000;

pub(crate) fn run(
    ffmpeg: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    report(tx, 0.02, "", "Building palette...");
    if let Some((w, h)) = raw_size(plan) {
        match split(ffmpeg, input, tmp_out, plan, (w, h), tx, cancel) {
            Ok(()) => return Ok(()),
            Err(ExportError::Cancelled) => return Err(ExportError::Cancelled),
            Err(e) => tracing::warn!("split GIF export failed ({e}); using one process"),
        }
        let _ = std::fs::remove_file(tmp_out);
    }
    two_pass(ffmpeg, input, tmp_out, plan, tx, cancel)
}

fn fps(gif: &GifSettings) -> u32 {
    gif.fps.clamp(1, 50)
}

/// Size of the GIF, when its raw frames are small enough to keep.
fn raw_size(plan: &ExportPlan) -> Option<(u32, u32)> {
    let v = plan.probe.as_ref()?.video.as_ref()?;
    // GIF stores a pixel aspect that raw frames would lose.
    if !matches!(
        v.sample_aspect_ratio.as_deref(),
        None | Some("1:1" | "0:1" | "N/A")
    ) {
        return None;
    }
    let (w, h) = if v.rotation.rem_euclid(180) == 90 {
        (v.height, v.width)
    } else {
        (v.width, v.height)
    };
    if w == 0 || h == 0 || v.rotation % 90 != 0 {
        return None;
    }
    let width = plan.gif.max_width.map_or(w, |max| max.min(w)).max(1);
    let height = ((u64::from(h) * u64::from(width) + u64::from(w) / 2) / u64::from(w)).max(1);
    let frames = plan.expected_duration_us.max(1) as u64 * u64::from(fps(&plan.gif)) / 1_000_000;
    let bytes = u64::from(width) * height * 4 * (frames + 2);
    (bytes <= MAX_RAW_BYTES).then_some((width, height as u32))
}

fn head() -> Vec<OsString> {
    ["-hide_banner", "-nostdin", "-y", "-progress", "pipe:1"]
        .map(OsString::from)
        .to_vec()
}

fn split(
    ffmpeg: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    (w, h): (u32, u32),
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let gif = &plan.gif;
    let fps = fps(gif);
    let work = tempfile::Builder::new()
        .prefix("gif-")
        .tempdir_in(tmp_out.parent().unwrap_or(Path::new(".")))?;
    let palette = work.path().join("palette.png");
    let raw = work.path().join("frames.raw");

    let (inputs, graph) = crate::join::video_source(plan, input);
    let scale = if gif.max_width.is_some() {
        format!(",scale={w}:{h}:flags=lanczos")
    } else {
        String::new()
    };
    // Every second pixel of every second line picks the same colours four times faster.
    let sample = if w >= 320 && h >= 160 {
        "scale=iw/2:ih/2:flags=neighbor,"
    } else {
        ""
    };
    let mut args = head();
    args.extend(inputs);
    args.extend([
        "-filter_complex".into(),
        format!(
            "{graph}fps={fps}{scale},format=bgra,split[raw][b];\
             [b]{sample}palettegen=max_colors={}:stats_mode=diff[palette]",
            gif.max_colors.clamp(8, 256)
        )
        .into(),
    ]);
    args.extend(["-map", "[raw]", "-f", "rawvideo"].map(OsString::from));
    args.push(raw.clone().into());
    args.extend(["-map", "[palette]"].map(OsString::from));
    args.push(palette.clone().into());
    spawn_ffmpeg_with_progress(
        ffmpeg,
        &args,
        plan.expected_duration_us.max(1),
        0.02,
        0.55,
        "Building palette...",
        tx,
        cancel,
    )?;

    let frame = u64::from(w) * u64::from(h) * 4;
    let bytes = std::fs::metadata(&raw)?.len();
    let frames = (bytes / frame) as usize;
    if frames == 0 || !bytes.is_multiple_of(frame) {
        return Err(ExportError::VerificationFailed(
            "unexpected raw frame size".into(),
        ));
    }
    // A process takes about as long to start as to dither ten small frames.
    let parts = (frames / 10).clamp(1, crate::join::cores().clamp(2, 12));
    let ranges: Vec<(usize, usize)> = (0..parts)
        .map(|i| (frames * i / parts, frames * (i + 1) / parts))
        .collect();
    let part_file = |i: usize| -> PathBuf { work.path().join(format!("part_{i}.gif")) };
    let done = Mutex::new(vec![0.0f32; parts]);
    crate::join::run_pool(&ranges, parts, |i, &(from, to)| {
        let mut args = head();
        args.extend(["-f", "rawvideo", "-pixel_format", "bgra"].map(OsString::from));
        args.extend([
            "-video_size".into(),
            format!("{w}x{h}").into(),
            "-framerate".into(),
            fps.to_string().into(),
            "-skip_initial_bytes".into(),
            (from as u64 * frame).to_string().into(),
            "-i".into(),
            raw.clone().into(),
            "-i".into(),
            palette.clone().into(),
            "-filter_complex".into(),
            format!("[0:v][1:v]paletteuse=dither={}", gif.dither.ffmpeg_arg()).into(),
            "-frames:v".into(),
            (to - from).to_string().into(),
            "-loop".into(),
            loop_arg(gif).into(),
            part_file(i).into(),
        ]);
        let part_us = (to - from) as i64 * 1_000_000 / i64::from(fps);
        run_ffmpeg(ffmpeg, &args, part_us.max(1), cancel, &|local, speed| {
            let mut done = done.lock().unwrap();
            done[i] = local;
            let all = done.iter().sum::<f32>() / parts as f32;
            report(tx, 0.55 + 0.41 * all, speed, "Writing GIF...");
        })
    })?;

    let mut joined = Vec::new();
    let mut written = 0;
    for i in 0..parts {
        let part = std::fs::read(part_file(i))?;
        written += append(&mut joined, &part, written, fps).ok_or_else(|| {
            ExportError::VerificationFailed("could not join the parts of the GIF".into())
        })?;
    }
    if written != frames {
        return Err(ExportError::VerificationFailed(format!(
            "GIF frame count mismatch: expected {frames}, got {written}"
        )));
    }
    joined.push(TRAILER);
    std::fs::write(tmp_out, joined)?;
    Ok(())
}

const EXTENSION: u8 = 0x21;
const GRAPHIC_CONTROL: u8 = 0xf9;
const IMAGE: u8 = 0x2c;
const TRAILER: u8 = 0x3b;

/// Add the frames of `part` to `out`: the header and loop count from the first part only, one
/// clock for the frame delays, and no trailer. Returns the number of frames added.
fn append(out: &mut Vec<u8>, part: &[u8], first: usize, fps: u32) -> Option<usize> {
    let table = |flags: u8| {
        if flags & 0x80 != 0 {
            3usize << ((flags & 7) + 1)
        } else {
            0
        }
    };
    // Length of a chain of data sub-blocks starting at `at`, with its terminator.
    let blocks = |at: usize| {
        let mut i = at;
        loop {
            let n = *part.get(i)? as usize;
            i += n + 1;
            if n == 0 {
                return Some(i - at);
            }
        }
    };
    // Centiseconds from the start to frame `n`, rounded like FFmpeg does for the whole clip.
    let clock = |n: usize| (n as u64 * 100 + u64::from(fps) / 2) / u64::from(fps);

    if part.get(..4)? != b"GIF8" {
        return None;
    }
    let mut at = 13 + table(*part.get(10)?);
    if first == 0 {
        out.extend_from_slice(part.get(..at)?);
    }
    let mut frames = 0;
    loop {
        match *part.get(at)? {
            TRAILER => return Some(frames),
            EXTENSION => {
                let control = *part.get(at + 1)? == GRAPHIC_CONTROL;
                let len = 2 + blocks(at + 2)?;
                let start = out.len();
                if control || first == 0 {
                    out.extend_from_slice(part.get(at..at + len)?);
                }
                if control {
                    let n = first + frames;
                    let delay = (clock(n + 1) - clock(n)) as u16;
                    out.get_mut(start + 4..start + 6)?
                        .copy_from_slice(&delay.to_le_bytes());
                }
                at += len;
            }
            IMAGE => {
                let len = 10 + table(*part.get(at + 9)?) + 1;
                let len = len + blocks(at + len)?;
                out.extend_from_slice(part.get(at..at + len)?);
                at += len;
                frames += 1;
            }
            _ => return None,
        }
    }
}

fn loop_arg(gif: &GifSettings) -> &'static str {
    if gif.loop_forever { "0" } else { "-1" }
}

/// One process for the palette and one for the GIF, each decoding the source.
fn two_pass(
    ffmpeg: &Path,
    input: &Path,
    tmp_out: &Path,
    plan: &ExportPlan,
    tx: Option<&Sender<ExportProgress>>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let gif = &plan.gif;
    let palette = tmp_out.with_extension("palette.png");
    let scale = match gif.max_width {
        Some(w) => format!(",scale='min(iw,{w})':-1:flags=lanczos"),
        None => String::new(),
    };
    let pre = format!("fps={}{scale}", fps(gif));
    let (inputs, graph) = crate::join::video_source(plan, input);
    let palette_input = inputs.iter().filter(|a| *a == "-i").count();
    let length = plan.expected_duration_us.max(1);

    let mut args = head();
    args.extend(inputs.iter().cloned());
    args.extend([
        "-an".into(),
        "-sn".into(),
        "-filter_complex".into(),
        format!(
            "{graph}{pre},palettegen=max_colors={}:stats_mode=diff",
            gif.max_colors.clamp(8, 256)
        )
        .into(),
        palette.as_os_str().to_os_string(),
    ]);
    let built = spawn_ffmpeg_with_progress(
        ffmpeg,
        &args,
        length,
        0.02,
        0.4,
        "Building palette...",
        tx,
        cancel,
    );
    if let Err(err) = built {
        let _ = std::fs::remove_file(&palette);
        return Err(err);
    }

    let mut args = head();
    args.extend(inputs);
    args.extend([
        "-i".into(),
        palette.as_os_str().to_os_string(),
        "-an".into(),
        "-sn".into(),
        "-filter_complex".into(),
        format!(
            "{graph}{pre}[x];[x][{palette_input}:v]paletteuse=dither={}",
            gif.dither.ffmpeg_arg()
        )
        .into(),
        "-loop".into(),
        loop_arg(gif).into(),
        "-f".into(),
        "gif".into(),
        tmp_out.as_os_str().to_os_string(),
    ]);
    let written = spawn_ffmpeg_with_progress(
        ffmpeg,
        &args,
        length,
        0.4,
        0.96,
        "Writing GIF...",
        tx,
        cancel,
    );
    let _ = std::fs::remove_file(&palette);
    written
}
