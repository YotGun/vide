use super::*;
use egui::{ColorImage, TextureHandle};
use std::sync::atomic::AtomicU64;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    process::{Command, Stdio},
    sync::Mutex,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameDestination {
    Clipboard,
    Beside,
    Folder,
}

// Keep approximate, pre-index seeks separate from known frame timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    Key(i64),
    Unindexed(i64),
    Exact(i64),
}

#[derive(Clone)]
struct ThumbRequest {
    id: u64,
    sample: Sample,
    indexed: bool,
    stop: Arc<AtomicBool>,
}

// 64 x 168 x 96 RGBA = 3.94 MiB. Keep the overview independent of
// recently viewed textures so revisiting one scene cannot evict the whole file.
const OVERVIEW: usize = 64;
const HOT_TEXTURES: usize = 96;
type Buffer = Arc<Mutex<BTreeMap<i64, Arc<ColorImage>>>>;

enum Work {
    Prepare {
        index: Option<Arc<FrameIndex>>,
        origin: i64,
        duration: i64,
    },
    Seek(ThumbRequest),
}

struct PreviewWorker {
    tx: Sender<Work>,
    buffer: Buffer,
    primed: Option<bool>,
}

// Fill the largest gaps first: start, middle, quarters, eighths, ...
// Only sample the index at the requested positions, even for feature-length files.
fn overview_plan(index: Option<&FrameIndex>, origin: i64, duration: i64) -> VecDeque<Sample> {
    let mut plan = VecDeque::new();
    let count = if index.is_some() { OVERVIEW } else { 8 };
    for i in 0..count {
        let slot = i.reverse_bits() >> (usize::BITS - count.trailing_zeros());
        // Cover the tail even on long files. Before indexing avoid seeking
        // exactly to EOF, where there may be no displayable frame.
        let intervals = if index.is_some() { count - 1 } else { count };
        let t = (duration as f64 * slot as f64 / intervals as f64).round() as i64;
        let sample = if let Some(idx) = index {
            let Some(frame) = frame_at(idx, t as f64 / 1e6, origin) else {
                continue;
            };
            let Some(us) = idx
                .last_keyframe_at_or_before(frame)
                .and_then(|i| pb_micros(idx, i, origin))
            else {
                continue;
            };
            Sample::Key(us.max(0))
        } else {
            Sample::Unindexed(t)
        };
        if !plan.contains(&sample) {
            plan.push_back(sample);
        }
    }
    plan
}

fn prefetch(
    decoder: &playback_mpv::PreviewDecoder,
    buffer: &Buffer,
    sample: Sample,
    timeline: Option<&(Arc<FrameIndex>, i64)>,
    rx: &Receiver<Work>,
) -> Result<bool, String> {
    let (t, indexed) = match sample {
        Sample::Key(t) => (t, true),
        Sample::Unindexed(t) => (t, false),
        Sample::Exact(_) => return Ok(true),
    };
    if buffer.lock().unwrap().contains_key(&t) {
        return Ok(true);
    }
    let seconds = t as f64 / 1e6;
    // Never fall back to an expensive exact seek or FFmpeg for speculative work.
    let Some(img) =
        decoder.seek_while(seconds + if indexed { 0.125 } else { 0. }, false, || {
            rx.is_empty()
        })?
    else {
        return Ok(false);
    };
    let pts = (img.position * 1e6).round() as i64;
    // With all-intra and short GOP sources the demuxer can land one
    // or more keys away. Retain that picture only at its verified timestamp.
    let key = if let Some((index, origin)) = timeline {
        let Some(frame) = frame_at(index, img.position, *origin) else {
            return Ok(true);
        };
        let Some(actual) = pb_micros(index, frame, *origin) else {
            return Ok(true);
        };
        if !index.entries[frame].keyframe || pts.abs_diff(actual) > 1_500 {
            return Ok(true);
        }
        actual.max(0)
    } else {
        pts
    };
    let image = Arc::new(ColorImage::from_rgb(img.size, &img.rgb));
    let mut map = buffer.lock().unwrap();
    if map.len() < OVERVIEW {
        map.insert(key, image);
    }
    Ok(true)
}

fn decode_thumb(
    decoder: &mut Option<playback_mpv::PreviewDecoder>,
    ffmpeg: Option<&Path>,
    path: &Path,
    job: &ThumbRequest,
) -> Result<ColorImage, String> {
    let ThumbRequest {
        sample,
        indexed,
        stop,
        ..
    } = job;
    let time = match *sample {
        Sample::Exact(t) | Sample::Key(t) | Sample::Unindexed(t) => t,
    };
    if stop.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    if let Some(d) = decoder.as_ref() {
        let seconds = time as f64 / 1e6;
        // Seek into the GOP to account for reordering, then verify presentation time.
        let result = match sample {
            Sample::Key(_) => d.seek(seconds + 0.125, false).and_then(|img| {
                if (img.position - seconds).abs() < 0.002 || stop.load(Ordering::Acquire) {
                    Ok(img)
                } else {
                    d.seek(seconds, true)
                }
            }),
            Sample::Unindexed(_) => d.seek(seconds, false),
            Sample::Exact(_) => d
                .seek_while(seconds, true, || !stop.load(Ordering::Acquire))
                .and_then(|img| img.ok_or_else(|| "Cancelled".to_owned())),
        };
        match result {
            Ok(img) if !indexed || (img.position - seconds).abs() < 0.002 => {
                return Ok(ColorImage::from_rgb(img.size, &img.rgb));
            }
            Err(_) if !stop.load(Ordering::Acquire) => *decoder = None,
            _ => {}
        }
    }
    if matches!(sample, Sample::Unindexed(_)) || stop.load(Ordering::Acquire) {
        return Err("Keyframe unavailable".into());
    }
    frame(
        ffmpeg.ok_or("Decoder unavailable")?,
        path,
        time.saturating_sub(1),
        true,
        stop,
    )
}

fn preview_worker(
    path: PathBuf,
    library: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    tx: Sender<BgMessage>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> PreviewWorker {
    let (send, rx) = bounded::<Work>(3);
    let buffer = Buffer::default();
    let store = buffer.clone();
    std::thread::spawn(move || {
        let mut decoder = None;
        let mut library = library;
        let mut plan = VecDeque::new();
        let mut timeline = None;
        let mut pause = Duration::ZERO;
        loop {
            // Foreground requests interrupt the cooldown between speculative seeks.
            // Background results never wake the UI or force a GPU upload.
            let work = if !plan.is_empty() || decoder.is_some() {
                let timeout = if plan.is_empty() {
                    Duration::from_secs(15)
                } else {
                    pause
                };
                match rx.recv_timeout(timeout) {
                    Ok(work) => Some(work),
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    Err(_) if plan.is_empty() => {
                        decoder = None;
                        continue;
                    }
                    Err(_) => None,
                }
            } else if let Ok(work) = rx.recv() {
                Some(work)
            } else {
                break;
            };
            let job = match work {
                Some(Work::Prepare {
                    index,
                    origin,
                    duration,
                }) => {
                    if library.is_none() {
                        continue;
                    }
                    if index.is_some() {
                        store.lock().unwrap().clear();
                    }
                    plan = overview_plan(index.as_deref(), origin, duration);
                    timeline = index.map(|idx| (idx, origin));
                    pause = Duration::from_millis(if decoder.is_some() { 12 } else { 100 });
                    continue;
                }
                Some(Work::Seek(job)) if job.stop.load(Ordering::Acquire) => continue,
                Some(Work::Seek(job)) => Some(job),
                None => None,
            };
            if decoder.is_none()
                && let Some(lib) = &library
            {
                decoder = playback_mpv::PreviewDecoder::open(lib, &path).ok();
                if decoder.is_none() {
                    library = None;
                    plan.clear();
                }
            }
            if let Some(job) = job {
                let result = decode_thumb(&mut decoder, ffmpeg.as_deref(), &path, &job);
                if !job.stop.load(Ordering::Acquire) {
                    if tx
                        .send(BgMessage::Preview(Decoded::Thumb(
                            job.id, job.sample, result,
                        )))
                        .is_err()
                    {
                        break;
                    }
                    wake();
                }
                pause = Duration::from_millis(100);
            } else if let (Some(d), Some(key)) = (decoder.as_ref(), plan.pop_front()) {
                let start = Instant::now();
                match prefetch(d, &store, key, timeline.as_ref(), &rx) {
                    Ok(true) => {}
                    Ok(false) => plan.push_front(key),
                    Err(_) => {
                        plan.clear();
                        decoder = None;
                    }
                }
                // Back off on high resolution media and slow disks.
                let elapsed = start.elapsed();
                pause = elapsed.max(Duration::from_millis(12));
                if elapsed > Duration::from_millis(200) {
                    plan.clear();
                }
            }
        }
    });
    PreviewWorker {
        tx: send,
        buffer,
        primed: None,
    }
}

#[derive(Debug)]
pub enum Decoded {
    Thumb(u64, Sample, Result<ColorImage, String>),
    Peaks(u64, Result<Vec<u8>, String>),
    Capture(Result<Option<ColorImage>, String>),
    FrameFolder(Option<(PathBuf, i64, PathBuf)>),
}

#[derive(Default)]
pub struct Previews {
    cache: VecDeque<(Sample, TextureHandle)>,
    worker: Option<PreviewWorker>,
    failed_key: Option<Sample>,
    last_key: Option<(Sample, i64, Instant)>,
    pub placeholder: bool,
    desired: Option<(i64, Instant)>,
    active: Option<ThumbRequest>,
    waveform_job: Option<(u64, Arc<AtomicBool>)>,
    frame_menu_time: i64,
    pub peaks: Vec<u8>,
    pub wave_error: Option<String>,
    pub capturing: bool,
    pub captured: Option<Instant>,
    pub clipboard: Option<ColorImage>,
    pub requested: bool,
    pub unavailable: bool,
    ready: Option<(Sample, ColorImage)>,
}
static REQUEST: AtomicU64 = AtomicU64::new(1);

impl Previews {
    pub fn reset(&mut self) {
        self.cancel_hover();
        self.stop_wave();
        self.worker = None;
        self.failed_key = None;
        self.ready = None;
        self.cache.clear();
        self.peaks.clear();
        self.wave_error = None;
        self.captured = None;
    }
    pub fn cancel_hover(&mut self) {
        if let Some(job) = self.active.take() {
            job.stop.store(true, Ordering::Release)
        }
        self.desired = None;
        self.last_key = None;
        self.placeholder = false;
        self.unavailable = false;
    }
    pub fn stop_wave(&mut self) {
        if let Some((_, cancel)) = self.waveform_job.take() {
            cancel.store(true, Ordering::Release)
        }
        self.wave_error = None;
    }
}

fn decode<T: Send + 'static>(
    mut cmd: Command,
    cancel: &AtomicBool,
    read: impl FnOnce(std::process::ChildStdout) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let pipe = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || read(pipe));
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Cancelled".into());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                return Err("Unable to decode this media".into());
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    reader.join().map_err(|_| "Decoder stopped")?
}

fn frame(
    ffmpeg: &Path,
    path: &Path,
    time: i64,
    small: bool,
    cancel: &AtomicBool,
) -> Result<ColorImage, String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-threads",
        "2",
        "-ss",
        &format!("{:.6}", time.max(0) as f64 / 1e6),
        "-i",
    ])
    .arg(media_index::safe_input_arg(path))
    .args(["-map", "0:v:0", "-frames:v", "1", "-an", "-sn"]);
    if small {
        cmd.args([
            "-vf",
            "scale=168:96:force_original_aspect_ratio=decrease:flags=fast_bilinear",
        ]);
    }
    cmd.args([
        "-threads",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "png",
        "-compression_level",
        "1",
        "pipe:1",
    ]);
    decode(cmd, cancel, |pipe| {
        let mut data = Vec::new();
        pipe.take(128 * 1024 * 1024)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        let img = image::load_from_memory_with_format(&data, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?
            .into_rgba8();
        Ok(ColorImage::from_rgba_unmultiplied(
            [img.width() as usize, img.height() as usize],
            &img,
        ))
    })
}

fn waveform(ffmpeg: &Path, path: &Path, dur: f64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-v", "error", "-threads", "1", "-i"])
        .arg(media_index::safe_input_arg(path))
        .args([
            "-map", "0:a:0", "-vn", "-sn", "-ac", "1", "-ar", "4000", "-f", "s16le", "pipe:1",
        ]);
    decode(cmd, cancel, move |mut pipe| {
        const N: usize = 2048;
        let stride = (dur * 4000. / N as f64).ceil().max(1.) as usize;
        let mut peaks = vec![0u8; N];
        let mut raw = [0u8; 8192];
        let mut index = 0;
        loop {
            let n = pipe.read(&mut raw).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            for pair in raw[..n].chunks_exact(2) {
                let bin = (index / stride).min(N - 1);
                let amp = i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs();
                peaks[bin] = peaks[bin].max((amp / 128).min(255) as u8);
                index += 1;
            }
        }
        if index == 0 {
            return Err("No audio samples".into());
        }
        peaks.truncate(index.div_ceil(stride));
        Ok(peaks)
    })
}

fn save_frame(img: &ColorImage, path: &Path) -> Result<(), String> {
    let mut bytes = Vec::new();
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            img.as_raw(),
            img.width() as u32,
            img.height() as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    for i in 1..100_000 {
        let file = path.with_file_name(format!("{stem}_frame_{i:03}.png"));
        match std::fs::File::create_new(&file) {
            Ok(mut out) => {
                if let Err(e) = out.write_all(&bytes) {
                    drop(out);
                    let _ = std::fs::remove_file(file);
                    return Err(e.to_string());
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("No free frame name".into())
}

impl AppState {
    fn frame_time(&self, secs: f64) -> i64 {
        if let Some(idx) = &self.current_index
            && let Some(i) = frame_at(idx, secs, self.playback_origin_us)
            && let Some(us) = pb_micros(idx, i, self.playback_origin_us)
        {
            return (us - 1).max(0);
        }
        (secs * 1e6) as i64
    }
    pub(super) fn prepare_previews(&mut self) {
        if self.tools.libmpv.is_none()
            || self.rename_hold.is_some()
            || self.loading_from_landing
            || self.switching_video
            || self.snapshot.video_width == 0
            || self.snapshot.duration_secs <= 0.
            || self.is_audio_only()
            || self.export_running
            || self
                .previews
                .worker
                .as_ref()
                .is_some_and(|w| w.primed == Some(self.current_index.is_some()))
        {
            return;
        }
        let Some(path) = self.snapshot.path.clone() else {
            return;
        };
        let w = self.previews.worker.get_or_insert_with(|| {
            preview_worker(
                path,
                self.tools.libmpv.clone(),
                self.tools.ffmpeg.clone(),
                self.bg_tx.clone(),
                self.wakeup.clone(),
            )
        });
        if w.tx
            .try_send(Work::Prepare {
                index: self.current_index.clone(),
                origin: self.playback_origin_us,
                duration: (self.snapshot.duration_secs * 1e6) as i64,
            })
            .is_ok()
        {
            w.primed = Some(self.current_index.is_some());
        }
    }
    pub fn preview(&mut self, ctx: &egui::Context, secs: f64) -> Option<TextureHandle> {
        if self.is_audio_only()
            || self.switching_video
            || self.loading_from_landing
            || self.rename_hold.is_some()
        {
            return None;
        }
        let origin = self.playback_origin_us;
        let indexed = self.current_index.as_ref().and_then(|idx| {
            let i = frame_at(idx, secs, origin)?;
            let t = pb_micros(idx, i, origin)?.max(0);
            let k = idx.last_keyframe_at_or_before(i)?;
            Some((t, Sample::Key(pb_micros(idx, k, origin)?.max(0))))
        });
        let (time, key) = indexed.unwrap_or_else(|| {
            let t = (secs.max(0.) * 1e6).round() as i64;
            (t, Sample::Unindexed(t / 250_000 * 250_000))
        });
        let p = &mut self.previews;
        p.requested = true;
        p.placeholder = false;
        let first_hover = p.desired.is_none();
        if p.desired.is_none_or(|(t, _)| t != time) {
            p.desired = Some((time, Instant::now()));
            p.unavailable = false;
        }
        let exact = if key == Sample::Key(time) {
            key
        } else {
            Sample::Exact(time)
        };
        if let Some(active) = &p.active
            && matches!(active.sample,Sample::Exact(t) if t!=time)
        {
            active.stop.store(true, Ordering::Release);
            p.active = None;
        }
        if let Some(tex) = p.cached(ctx, exact) {
            if exact == key {
                p.last_key = Some((key, time, Instant::now()));
            }
            return Some(tex);
        }
        let current = p.cached(ctx, key);
        let missing = current.is_none();
        // Keep the last key visible across a nearby GOP boundary for a few
        // frames. Never bridge a jump, a new hover, or a change of file.
        let placeholder = if !missing {
            p.last_key = Some((key, time, Instant::now()));
            current
        } else if let Some((previous, from, at)) = p.last_key
            && !p.unavailable
            && time.abs_diff(from)
                <= (self.snapshot.duration_secs * 40_000.).clamp(500_000., 4_000_000.) as u64
            && at.elapsed() < Duration::from_millis(100)
        {
            ctx.request_repaint_after(Duration::from_millis(100).saturating_sub(at.elapsed()));
            p.cached(ctx, previous)
        } else {
            // A nearby key may be ahead of the cursor when the overview is
            // sparse. Prefer the closest and always mark it as a placeholder.
            let limit = (self.snapshot.duration_secs * 12_000.).clamp(500_000., 12_000_000.) as u64;
            let nearest = p.worker.as_ref().and_then(|w| {
                let map = w.buffer.try_lock().ok()?;
                [map.range(..=time).next_back(), map.range(time..).next()]
                    .into_iter()
                    .flatten()
                    .map(|(&t, _)| t)
                    .min_by_key(|&t| t.abs_diff(time))
                    .filter(|&t| t.abs_diff(time) <= limit)
            });
            nearest.and_then(|t| p.cached(ctx, Sample::Key(t)))
        };
        p.placeholder = placeholder.is_some();
        // Coalesce pointer events while a seek is running. Only the latest hover
        // position will be requested when the worker wakes the UI.
        if p.active.is_some() || p.unavailable {
            return placeholder;
        }
        let sample = if missing && p.failed_key != Some(key) {
            key
        } else {
            let age = p.desired?.1.elapsed();
            let delay = Duration::from_millis(22);
            // The first hover can refine a buffered key immediately. During
            // motion, wait just over one 60 Hz refresh before refining again.
            if !first_hover && age < delay {
                ctx.request_repaint_after(delay - age);
                return placeholder;
            }
            exact
        };
        let path = self.snapshot.path.clone()?;
        if self.tools.libmpv.is_none() && self.tools.ffmpeg.is_none() {
            p.unavailable = true;
            return placeholder;
        }
        let worker = p.worker.get_or_insert_with(|| {
            preview_worker(
                path,
                self.tools.libmpv.clone(),
                self.tools.ffmpeg.clone(),
                self.bg_tx.clone(),
                self.wakeup.clone(),
            )
        });
        let job = ThumbRequest {
            id: REQUEST.fetch_add(1, Ordering::Relaxed),
            sample,
            indexed: indexed.is_some(),
            stop: Arc::new(AtomicBool::new(false)),
        };
        match worker.tx.try_send(Work::Seek(job.clone())) {
            Ok(()) => p.active = Some(job),
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                ctx.request_repaint_after(Duration::from_millis(12))
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                p.worker = None;
                p.unavailable = true;
            }
        }
        placeholder
    }
    pub(super) fn ensure_waveform(&mut self) {
        if self.previews.waveform_job.is_some()
            || !self.previews.peaks.is_empty()
            || self.previews.wave_error.is_some()
            || self.snapshot.duration_secs <= 0.
            || self
                .current_probe
                .as_ref()
                .is_none_or(|p| p.audio_streams.is_empty())
        {
            return;
        }
        let (Some(ff), Some(path), Some(fp)) = (
            self.tools.ffmpeg.clone(),
            self.snapshot.path.clone(),
            self.current_fingerprint,
        ) else {
            return;
        };
        let id = REQUEST.fetch_add(1, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        self.previews.waveform_job = Some((id, stop.clone()));
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        let persist = self.persist.clone();
        let dur = self.snapshot.duration_secs;
        std::thread::spawn(move || {
            let cached = MediaLibrary::open_default()
                .ok()
                .and_then(|l| l.load_waveform(&path, fp));
            let result = if let Some(data) = cached {
                Ok(data)
            } else {
                waveform(&ff, &path, dur, &stop)
                    .inspect(|data| persist.save_waveform(path, fp, data.clone()))
            };
            if !stop.load(Ordering::Acquire) {
                let _ = tx.send(BgMessage::Preview(Decoded::Peaks(id, result)));
                wake()
            }
        });
    }
    pub fn frame_menu(&mut self) {
        self.previews.frame_menu_time = self.frame_time(self.display_position_secs());
        self.menu(ActivePopover::Frame);
    }

    pub fn capture(&mut self, destination: FrameDestination) {
        if self.previews.capturing || self.is_audio_only() || self.dialog_open {
            return;
        }
        let Some(path) = self.snapshot.path.clone() else {
            return;
        };
        let time = if self.active_popover == ActivePopover::Frame
            && destination != FrameDestination::Clipboard
        {
            self.previews.frame_menu_time
        } else {
            self.frame_time(self.display_position_secs())
        };
        self.active_popover = ActivePopover::None;
        match destination {
            FrameDestination::Folder => {
                self.dialog_open = true;
                let tx = self.bg_tx.clone();
                let wake = self.wakeup.clone();
                std::thread::spawn(move || {
                    let mut picker = rfd::FileDialog::new().set_title("Save frame in folder");
                    if let Some(dir) = path.parent() {
                        picker = picker.set_directory(dir);
                    }
                    let picked = picker.pick_folder().map(|dir| (path, time, dir));
                    let _ = tx.send(BgMessage::Preview(Decoded::FrameFolder(picked)));
                    wake();
                });
            }
            FrameDestination::Beside => self.decode_capture(path.clone(), time, Some(path)),
            FrameDestination::Clipboard => self.decode_capture(path, time, None),
        }
    }

    fn decode_capture(&mut self, path: PathBuf, time: i64, output: Option<PathBuf>) {
        let Some(ff) = self.tools.ffmpeg.clone() else {
            self.player.capture_error = Some("FFmpeg unavailable".into());
            return;
        };
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        self.previews.capturing = true;
        self.player.capture_error = None;
        std::thread::spawn(move || {
            let result = frame(&ff, &path, time, false, &AtomicBool::new(false)).and_then(|img| {
                if let Some(target) = output {
                    save_frame(&img, &target).map(|()| None)
                } else {
                    Ok(Some(img))
                }
            });
            let _ = tx.send(BgMessage::Preview(Decoded::Capture(result)));
            wake()
        });
    }

    pub(super) fn receive_preview(&mut self, result: Decoded) {
        let p = &mut self.previews;
        match result {
            Decoded::Thumb(id, sample, result)
                if p.active.as_ref().is_some_and(|job| id == job.id) =>
            {
                p.active = None;
                match result {
                    Ok(img) => p.ready = Some((sample, img)),
                    Err(_) => {
                        if !matches!(sample, Sample::Exact(_)) {
                            p.failed_key = Some(sample);
                        }
                        p.unavailable = p.desired.is_some_and(|(t, _)| {
                            sample == Sample::Exact(t) || sample == Sample::Key(t)
                        });
                    }
                }
            }
            Decoded::Peaks(id, res) if p.waveform_job.as_ref().is_some_and(|(i, _)| id == *i) => {
                p.waveform_job = None;
                match res {
                    Ok(data) => p.peaks = data,
                    Err(e) => p.wave_error = Some(e),
                }
            }
            Decoded::FrameFolder(picked) => {
                self.dialog_open = false;
                if let Some((path, time, dir)) = picked {
                    let output = dir.join(path.file_name().unwrap_or_default());
                    self.decode_capture(path, time, Some(output));
                }
            }
            Decoded::Capture(result) => {
                p.capturing = false;
                match result {
                    Ok(img) => {
                        p.clipboard = img;
                        p.captured = Some(Instant::now());
                    }
                    Err(e) => self.player.capture_error = Some(e),
                }
            }
            _ => {}
        }
    }
}

impl Previews {
    fn upload(
        &mut self,
        ctx: &egui::Context,
        sample: Sample,
        img: Arc<ColorImage>,
    ) -> TextureHandle {
        let tex = ctx.load_texture("seek_preview", img, egui::TextureOptions::LINEAR);
        if self.cache.len() >= HOT_TEXTURES {
            self.cache.pop_front();
        }
        self.cache.push_back((sample, tex.clone()));
        tex
    }
    fn cached(&mut self, ctx: &egui::Context, sample: Sample) -> Option<TextureHandle> {
        if let Some(pos) = self.cache.iter().position(|(k, _)| *k == sample) {
            if pos + 1 < self.cache.len() {
                let entry = self.cache.remove(pos)?;
                self.cache.push_back(entry);
            }
            return self.cache.back().map(|(_, texture)| texture.clone());
        }
        let Sample::Key(time) = sample else {
            return None;
        };
        let image = self
            .worker
            .as_ref()?
            .buffer
            .try_lock()
            .ok()?
            .get(&time)?
            .clone();
        Some(self.upload(ctx, sample, image))
    }
    pub fn begin(&mut self, ctx: &egui::Context) {
        self.requested = false;
        if let Some((time, img)) = self.ready.take() {
            let _ = self.upload(ctx, time, Arc::new(img));
        }
        if let Some(img) = self.clipboard.take() {
            ctx.copy_image(img)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Use an indexed, local test video. Measures readiness at the UI boundary,
    /// including the first texture upload request, before monitor presentation.
    #[test]
    #[ignore = "set VIDE_PREVIEW_BENCH to a video file"]
    fn benchmark_preview_buffer() {
        let path = PathBuf::from(std::env::var_os("VIDE_PREVIEW_BENCH").unwrap())
            .canonicalize()
            .unwrap();
        let tools = discover_tools();
        let idx = Arc::new(
            build_frame_index(
                tools.ffprobe.as_ref().unwrap(),
                &path,
                &AtomicBool::new(false),
            )
            .unwrap(),
        );
        let ctx = egui::Context::default();
        let mut s = AppState::for_ui_test();
        s.tools = tools;
        s.snapshot.path = Some(path);
        s.snapshot.video_width = 1280;
        s.snapshot.duration_secs = idx.total_duration_us() as f64 / 1e6;
        s.current_index = Some(idx);
        let duration = s.snapshot.duration_secs;
        let tick = |s: &mut AppState, t: f64| {
            while let Ok(BgMessage::Preview(result)) = s.bg_rx.try_recv() {
                s.receive_preview(result);
            }
            s.previews.begin(&ctx);
            s.preview(&ctx, t).is_some()
        };
        for phase in ["cold", "buffered", "repeat", "sweep"] {
            if phase == "buffered" || phase == "sweep" {
                s.previews.reset();
                // Start the same background work as normal playback.
                s.prepare_previews();
                std::thread::sleep(Duration::from_secs(3));
            }
            let mut first = vec![];
            let mut exact = vec![];
            let mut immediate = 0;
            let count = match phase {
                "cold" => 1,
                "sweep" => 180,
                _ => 20,
            };
            for i in 0..count {
                let f = if phase == "sweep" {
                    (i as f64 + 0.5) / count as f64
                } else {
                    ((i * 13 + 7) % 20) as f64 / 20. + 0.028
                };
                let t = duration * f;
                let start = Instant::now();
                let mut found = false;
                loop {
                    let got = tick(&mut s, t);
                    if got && !found {
                        if start.elapsed() < Duration::from_millis(1) {
                            immediate += 1;
                        }
                        first.push(start.elapsed().as_micros());
                        found = true;
                    }
                    if phase == "sweep" {
                        std::thread::sleep(Duration::from_millis(16));
                        break;
                    }
                    if got && !s.previews.placeholder {
                        exact.push(start.elapsed().as_micros());
                        break;
                    }
                    assert!(start.elapsed() < Duration::from_secs(6));
                    std::thread::sleep(Duration::from_millis(1));
                }
                if phase != "sweep" {
                    s.previews.cancel_hover();
                }
            }
            first.sort_unstable();
            exact.sort_unstable();
            let median = |v: &[u128]| v.get(v.len() / 2).copied().unwrap_or_default();
            eprintln!(
                "{phase} sub-ms={immediate}/{count}, blank={}, first median={} us, exact median={} us, first max={} us",
                count - first.len(),
                median(&first),
                median(&exact),
                first.last().unwrap_or(&0)
            );
        }
    }

    #[test]
    fn overview_is_progressive_bounded_and_preserves_source_timing() {
        let origin = 3_000_000;
        let mut idx = FrameIndex {
            time_base: media_core::Rational::MICROS,
            entries: (0..600)
                .map(|i| media_core::FrameEntry {
                    pts: origin + i * 1_000_000,
                    duration: Some(1_000_000),
                    keyframe: i % 2 == 0,
                    size: 0,
                })
                .collect(),
            start_time: Some(origin),
            reliable: true,
            has_reordering: false,
            version: media_core::FRAME_INDEX_VERSION,
        };
        let plan = overview_plan(Some(&idx), origin, 600_000_000);
        assert_eq!(plan.len(), OVERVIEW);
        assert_eq!(plan[0], Sample::Key(0));
        assert!(matches!(plan[1], Sample::Key(290_000_000..=310_000_000)));
        assert!(plan.contains(&Sample::Key(598_000_000)));
        for entry in idx.entries.iter_mut().skip(1) {
            entry.keyframe = false;
        }
        assert_eq!(
            overview_plan(Some(&idx), origin, 600_000_000),
            [Sample::Key(0)]
        );
        assert!(
            overview_plan(None, 0, 600_000_000)
                .iter()
                .all(|s| matches!(s,Sample::Unindexed(t) if *t<600_000_000))
        );
    }

    #[test]
    fn buffered_key_is_immediate_and_cannot_replace_exact_or_cross_files() {
        let ctx = egui::Context::default();
        let mut state = AppState::for_ui_test();
        state.snapshot.path = Some("test.mp4".into());
        state.snapshot.duration_secs = 600.;
        let (tx, _rx) = bounded(1);
        let buffer = Buffer::default();
        let image = ColorImage::from_rgb([1, 1], &[255, 0, 0]);
        buffer
            .lock()
            .unwrap()
            .insert(104_000_000, Arc::new(image.clone()));
        state.previews.worker = Some(PreviewWorker {
            tx,
            buffer,
            primed: Some(true),
        });
        let key = state.preview(&ctx, 102.).unwrap();
        assert!(state.previews.placeholder);
        state.previews.ready = Some((Sample::Exact(102_000_000), image));
        state.previews.begin(&ctx);
        assert_ne!(state.preview(&ctx, 102.).unwrap().id(), key.id());
        assert!(!state.previews.placeholder);
        state.previews.reset();
        assert!(state.preview(&ctx, 102.).is_none());
    }

    #[test]
    fn nearby_seeks_keep_the_key_until_replaced_but_jumps_do_not() {
        let mut state = AppState::for_ui_test();
        let ctx = egui::Context::default();
        state.snapshot.path = Some("clip.mp4".into());
        state.snapshot.duration_secs = 45.;
        state.previews.ready = Some((
            Sample::Unindexed(0),
            ColorImage::from_rgb([1, 1], &[1, 2, 3]),
        ));
        state.previews.begin(&ctx);
        // Simulate a worker busy decoding the next keyframe.
        state.previews.active = Some(ThumbRequest {
            id: 1,
            sample: Sample::Key(0),
            indexed: false,
            stop: Arc::new(AtomicBool::new(false)),
        });
        let key = state.preview(&ctx, 0.2).unwrap();
        assert_eq!(state.preview(&ctx, 0.3).unwrap().id(), key.id());
        assert!(state.previews.placeholder);
        assert!(state.preview(&ctx, 32.5).is_none());
        state.previews.cancel_hover();
        assert!(state.preview(&ctx, 0.3).is_none());
        state.switching_video = true;
        assert!(state.preview(&ctx, 0.2).is_none());
    }

    #[test]
    fn bounded_thumbnails_full_size_captures_and_audio_peaks() {
        let ff = discover_tools().ffmpeg.unwrap();
        let dir = std::env::temp_dir().join(format!("vide-preview-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let src = dir.join("cut.mp4");
        assert!(
            Command::new(&ff)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=320x180:r=30:d=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac"
                ])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        let cancel = AtomicBool::new(false);
        let thumb = frame(&ff, &src, 300000, true, &cancel).unwrap();
        assert!(thumb.width() <= 168 && thumb.height() <= 96);
        let full = frame(&ff, &src, 300000, false, &cancel).unwrap();
        assert_eq!(full.size, [320, 180]);
        save_frame(&full, &src).unwrap();
        save_frame(&full, &src).unwrap();
        assert_eq!(
            std::fs::read(dir.join("cut_frame_001.png")).unwrap(),
            std::fs::read(dir.join("cut_frame_002.png")).unwrap()
        );
        // Keep the OS clipboard and folder picker untouched in automated tests.
        let mut s = AppState::for_ui_test();
        s.tools = discover_tools();
        s.snapshot.path = Some(src.clone());
        s.snapshot.position_secs = 0.3;
        let receive = |s: &mut AppState| {
            let BgMessage::Preview(result) = s.bg_rx.recv_timeout(Duration::from_secs(20)).unwrap()
            else {
                panic!("expected a decoded frame");
            };
            s.receive_preview(result);
            assert!(!s.previews.capturing);
            assert!(s.player.capture_error.is_none());
        };
        s.current_probe = Some(probe_media(s.tools.ffprobe.as_ref().unwrap(), &src).unwrap());
        s.current_fingerprint = Some(FileFingerprint::from_path(&src).unwrap());
        let report = s.build_diagnostics_text();
        for field in [
            "Name: cut.mp4",
            "[Video]",
            "Demuxer ID 1",
            "FFmpeg index 0",
            "Resolution: 320 × 180",
            "Frame rate: 30 fps",
            "[Audio]",
            "Sample rate: 44100 Hz",
            "Channel layout: mono",
            "[Playback & system]",
        ] {
            assert!(report.contains(field), "missing {field} in {report}");
        }
        assert!(!report.contains(&*dir.to_string_lossy()));
        s.current_index = Some(Arc::new(
            build_frame_index(s.tools.ffprobe.as_ref().unwrap(), &src, &cancel).unwrap(),
        ));
        let ctx = egui::Context::default();
        assert!(s.preview(&ctx, 0.3).is_none());
        receive(&mut s);
        s.previews.begin(&ctx);
        assert_eq!(s.previews.cache[0].0, Sample::Key(0));
        let key = s.preview(&ctx, 0.3).unwrap();
        assert!(s.previews.placeholder);
        s.previews.desired.as_mut().unwrap().1 -= Duration::from_millis(50);
        assert_eq!(s.preview(&ctx, 0.3).unwrap().id(), key.id());
        receive(&mut s);
        s.previews.begin(&ctx);
        assert_ne!(s.preview(&ctx, 0.3).unwrap().id(), key.id());
        assert!(!s.previews.placeholder);
        assert_eq!(s.preview(&ctx, 0.6).unwrap().id(), key.id());
        assert!(s.previews.placeholder);
        // A queued result from a previous file must never reach the new cache.
        s.previews.desired.as_mut().unwrap().1 -= Duration::from_millis(50);
        s.preview(&ctx, 0.6);
        let stale = s.bg_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        s.previews.reset();
        let BgMessage::Preview(stale) = stale else {
            panic!("expected preview")
        };
        s.receive_preview(stale);
        s.previews.begin(&ctx);
        assert!(s.previews.cache.is_empty() && s.previews.worker.is_none());
        s.current_index = None;
        s.capture(FrameDestination::Clipboard);
        receive(&mut s);
        assert_eq!(s.previews.clipboard.take().unwrap(), full);
        assert!(!dir.join("cut_frame_003.png").exists());

        s.frame_menu();
        s.snapshot.position_secs = 0.8;
        s.capture(FrameDestination::Beside);
        receive(&mut s);
        assert_eq!(
            std::fs::read(dir.join("cut_frame_003.png")).unwrap(),
            std::fs::read(dir.join("cut_frame_001.png")).unwrap()
        );
        let chosen = dir.join("chosen");
        std::fs::create_dir(&chosen).unwrap();
        s.receive_preview(Decoded::FrameFolder(Some((
            src.clone(),
            300000,
            chosen.clone(),
        ))));
        receive(&mut s);
        let output = chosen.join("cut_frame_001.png");
        assert_eq!(
            std::fs::read(&output).unwrap(),
            std::fs::read(dir.join("cut_frame_001.png")).unwrap()
        );
        std::fs::remove_file(output).unwrap();
        std::fs::remove_dir(chosen).unwrap();
        let peaks = waveform(&ff, &src, 1., &cancel).unwrap();
        assert!(peaks.len() <= 2048 && peaks.iter().any(|&x| x > 0));
        cancel.store(true, Ordering::Release);
        assert!(frame(&ff, &src, 0, true, &cancel).is_err());
        for f in std::fs::read_dir(&dir).unwrap() {
            std::fs::remove_file(f.unwrap().path()).unwrap()
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
