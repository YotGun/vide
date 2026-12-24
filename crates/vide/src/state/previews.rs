use super::*;
use egui::{ColorImage, TextureHandle};
use std::sync::atomic::{AtomicI64, AtomicU64};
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
// Every frame around the pointer, so that moving it shows exact frames at once.
// 600 frames are 37 MiB, freed with the decoder.
const HOVER_BEFORE: usize = 120;
const HOVER_AFTER: usize = 180;
const HOVER_FRAMES: usize = 600;
// Playing on to a frame this close costs less than a new seek.
const NEARBY: usize = 12;
// How far a moving pointer may be from the decoder and still be caught up with.
const REACH: usize = 48;
// A pointer moving less than this per refresh is looking for a frame. A faster
// one is looking for a scene, where keyframes will do.
const SLOW_MOVE_US: u64 = 150_000;
const MOVING: Duration = Duration::from_millis(40);
const NO_HOVER: i64 = -1;

#[derive(Default)]
struct Pictures {
    keys: BTreeMap<i64, Arc<ColorImage>>,
    frames: BTreeMap<i64, Arc<ColorImage>>,
}

impl Pictures {
    fn keep(&mut self, time: i64, image: Arc<ColorImage>, hover: i64) {
        self.frames.insert(time, image);
        while self.frames.len() > HOVER_FRAMES {
            let (Some((&first, _)), Some((&last, _))) =
                (self.frames.first_key_value(), self.frames.last_key_value())
            else {
                return;
            };
            let farthest = if first.abs_diff(hover) > last.abs_diff(hover) {
                first
            } else {
                last
            };
            self.frames.remove(&farthest);
        }
    }
}

struct Shared {
    pictures: Mutex<Pictures>,
    /// Playback position under the pointer.
    hover: AtomicI64,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            pictures: Mutex::default(),
            hover: AtomicI64::new(NO_HOVER),
        }
    }
}

impl Shared {
    fn hover(&self) -> Option<i64> {
        Some(self.hover.load(Ordering::Acquire)).filter(|&t| t != NO_HOVER)
    }
}

type Buffer = Arc<Shared>;

enum Work {
    Prepare {
        index: Option<Arc<FrameIndex>>,
        origin: i64,
        duration: i64,
    },
    Seek(ThumbRequest),
    /// Only with an exact seek, after playing on to the frame has failed.
    Exact(ThumbRequest),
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
    timeline: Option<&Strip>,
    rx: &Receiver<Work>,
) -> Result<bool, String> {
    let (t, indexed) = match sample {
        Sample::Key(t) => (t, true),
        Sample::Unindexed(t) => (t, false),
        Sample::Exact(_) => return Ok(true),
    };
    if buffer.pictures.lock().unwrap().keys.contains_key(&t) {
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
    let key = if let Some(Strip { index, origin, .. }) = timeline {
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
    let keys = &mut buffer.pictures.lock().unwrap().keys;
    if keys.len() < OVERVIEW {
        keys.insert(key, image);
    }
    Ok(true)
}

/// Every frame around the pointer, decoded before the pointer reaches it.
struct Strip {
    buffer: Buffer,
    index: Arc<FrameIndex>,
    origin: i64,
    /// The frame the decoder is on, when that is certain.
    at: Option<usize>,
    /// Indexed frames that the decoder never shows.
    absent: Vec<usize>,
    failures: u8,
    /// The frame last seen under the pointer, and which way it went.
    pointer: usize,
    backward: bool,
    slow: bool,
}

impl Strip {
    fn time(&self, i: usize) -> Option<i64> {
        pb_micros(&self.index, i, self.origin)
    }

    fn frame(&self, sample: Sample) -> Option<usize> {
        let (Sample::Exact(time) | Sample::Key(time)) = sample else {
            return None;
        };
        let i = frame_at(&self.index, time as f64 / 1e6, self.origin)?;
        (self.time(i)?.max(0) == time).then_some(i)
    }

    fn key(&self, i: usize) -> usize {
        self.index.last_keyframe_at_or_before(i).unwrap_or(0)
    }

    /// The last frame to keep ahead of a pointer on frame `i`.
    fn reach(&self, i: usize) -> usize {
        (i + HOVER_AFTER).min(self.index.len() - 1)
    }

    fn usable(&self) -> bool {
        self.failures < 3 && self.index.reliable && !self.index.is_empty()
    }

    fn keep(&self, i: usize, image: ColorImage) {
        if let Some(time) = self.time(i).filter(|&t| t >= 0) {
            let hover = self.buffer.hover().unwrap_or(time);
            let mut pictures = self.buffer.pictures.lock().unwrap();
            pictures.keep(time, Arc::new(image), hover);
        }
    }

    fn picture(&self, i: usize) -> Option<ColorImage> {
        let time = self.time(i)?;
        let pictures = self.buffer.pictures.lock().unwrap();
        pictures.frames.get(&time).map(|image| (**image).clone())
    }

    /// The frame under the pointer, noting how it got there.
    fn follow(&mut self) -> Option<usize> {
        let hover = self.buffer.hover()?;
        let i = frame_at(&self.index, hover as f64 / 1e6, self.origin)?;
        if i != self.pointer {
            self.backward = i < self.pointer;
            self.slow = i.abs_diff(self.pointer) <= REACH;
            self.pointer = i;
        }
        Some(i)
    }

    /// The nearest frames still missing around the pointer: the way it is
    /// moving first. None during a jump, which a request answers.
    fn missing(&mut self) -> Option<(usize, usize)> {
        if !self.usable() {
            return None;
        }
        let i = self.follow()?;
        let pictures = self.buffer.pictures.lock().unwrap();
        let has = |i: usize| {
            self.time(i)
                .is_none_or(|t| t < 0 || pictures.frames.contains_key(&t))
                || self.absent.contains(&i)
        };
        let caught_up = self.at.is_some_and(|at| at.abs_diff(i) <= REACH);
        if !(has(i) || self.slow && caught_up) {
            return None;
        }
        // Carry on from the decoder's frame when the pointer is just ahead.
        let from = self
            .at
            .filter(|at| (*at..i).contains(at) && i - at <= REACH);
        let from = from.map_or(i, |at| at + 1);
        // Reach back to a keyframe when it is close. Otherwise start midway.
        let start = i.saturating_sub(HOVER_BEFORE);
        let start = Some(self.key(start))
            .filter(|key| start - key <= HOVER_BEFORE)
            .unwrap_or(start);
        let own = self.key(i).max(start);
        let mut ranges = [(from, self.reach(i)), (own, i), (start, own)];
        if self.backward {
            ranges.rotate_left(1);
        }
        ranges.into_iter().find_map(|(from, to)| {
            let first = (from..=to).find(|&i| !has(i))?;
            let end = (first..=to).take_while(|&i| !has(i)).last()?;
            Some((first, end))
        })
    }

    /// Put the decoder on frame `i` or shortly before it, whichever is the
    /// fastest way to have it. `back` starts early enough to have the frames
    /// that a pointer moving backwards needs next. False when interrupted.
    fn approach(
        &mut self,
        decoder: &playback_mpv::PreviewDecoder,
        i: usize,
        back: bool,
        keep: impl Fn() -> bool,
    ) -> Result<bool, String> {
        if self.at.is_some_and(|at| at < i && i - at <= NEARBY) {
            return Ok(true);
        }
        let key = self.key(i);
        let near = i - key <= if back { HOVER_BEFORE } else { NEARBY };
        let way = if near || decoder.is_large() {
            [(key, false), (i, true)]
        } else {
            [(if back { i - HOVER_BEFORE } else { i }, true); 2]
        };
        for (to, exact) in way {
            let Some(time) = self.time(to) else {
                continue;
            };
            let seconds = time.max(0) as f64 / 1e6;
            // Seek into the GOP to account for reordering, then verify
            // presentation time.
            let into = if exact { 0. } else { 0.125 };
            self.at = None;
            let Some(image) = decoder.seek_while(seconds + into, exact, &keep)? else {
                return Ok(false);
            };
            if (image.position - seconds).abs() < 0.002 {
                self.keep(to, ColorImage::from_rgb(image.size, &image.rgb));
                self.at = Some(to);
                return Ok(true);
            }
        }
        Err("Frame unavailable".into())
    }

    /// Decode every frame up to `end`. Stops early to answer `goal`, or for
    /// work that can't be done on the way, which is returned.
    fn play(
        &mut self,
        decoder: &playback_mpv::PreviewDecoder,
        end: usize,
        mut goal: Option<ThumbRequest>,
        rx: &Receiver<Work>,
        reply: impl Fn(&ThumbRequest, Result<ColorImage, String>),
    ) -> Result<Option<Work>, Option<Work>> {
        let Some(start) = self.at.filter(|&at| at < end) else {
            return Ok(goal.map(Work::Exact));
        };
        let large = decoder.is_large();
        let mut pointer = self.buffer.hover();
        let mut moved = None;
        let mut target = goal.as_ref().and_then(|job| self.frame(job.sample));
        let mut taken = Vec::with_capacity(end - start);
        let mut next = None;
        let mut stopped = false;
        let result = decoder.play(
            end - start,
            |n| Some(self.time(start + 1 + n)? as f64 / 1e6),
            |n, image| {
                let i = start + 1 + n;
                taken.push((i, ColorImage::from_rgb(image.size, &image.rgb)));
                if stopped {
                    return false;
                }
                if goal.as_ref().is_some_and(ThumbRequest::stopped) {
                    goal = None;
                    target = None;
                }
                if goal.is_none() {
                    match rx.try_recv() {
                        Ok(Work::Seek(job)) if job.stopped() => {}
                        Ok(Work::Seek(job)) => {
                            target = self
                                .frame(job.sample)
                                .filter(|&t| t > start && t <= end)
                                .filter(|&t| {
                                    // Otherwise a new seek is faster.
                                    t <= i + REACH
                                        || (self.slow && self.backward)
                                        || (large && self.key(t) <= i)
                                });
                            if target.is_some() {
                                goal = Some(job);
                            } else {
                                next = Some(Work::Seek(job));
                            }
                        }
                        Ok(work) => next = Some(work),
                        Err(_) => {}
                    }
                }
                let hover = self.buffer.hover();
                if hover != pointer {
                    pointer = hover;
                    moved = Some(Instant::now());
                }
                // While the pointer moves, get ahead of it before stopping.
                let ahead = |t: usize| {
                    let p = pointer.and_then(|p| self.frame(Sample::Exact(p)));
                    let Some(p) = p.filter(|&p| p >= t && p - t <= REACH) else {
                        return t;
                    };
                    let moving = moved.is_some_and(|at| at.elapsed() < MOVING);
                    p + if moving { NEARBY } else { 0 }
                };
                stopped = next.is_some()
                    || target.is_some_and(|t| i >= t && i >= ahead(t))
                    || (goal.is_none() && self.buffer.hover().is_none());
                !stopped
            },
        );
        self.at = None;
        let Ok(count) = result else {
            // None of these can be trusted. Leave the answer to a seek.
            self.failures += 1;
            return Err(next.or(goal.map(Work::Exact)));
        };
        self.at = Some(start + count);
        if !stopped && start + count < end {
            self.absent.push(start + count + 1);
        }
        for (i, image) in taken {
            if target == Some(i)
                && let Some(job) = goal.take()
            {
                reply(&job, Ok(image.clone()));
            }
            self.keep(i, image);
        }
        Ok(next.or(goal.map(Work::Exact)))
    }
}

impl ThumbRequest {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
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
        Quality::Thumbnail,
        stop,
    )
}

fn preview_worker(
    path: PathBuf,
    library: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    hardware: bool,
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
        let mut strip: Option<Strip> = None;
        let mut pending = None;
        let mut pause = Duration::ZERO;
        let reply = |job: &ThumbRequest, result| {
            if !job.stopped() {
                // Without a receiver the next `recv` ends this thread too.
                let _ = tx.send(BgMessage::Preview(Decoded::Thumb(
                    job.id, job.sample, result,
                )));
                wake();
            }
        };
        loop {
            let hovering = store.hover().is_some();
            let missing = strip
                .as_mut()
                .filter(|_| library.is_some())
                .and_then(Strip::missing);
            // Foreground requests interrupt the cooldown between speculative seeks.
            // Background results never wake the UI or force a GPU upload.
            let timeout = if missing.is_some() {
                Some(Duration::ZERO)
            } else if !plan.is_empty() {
                Some(pause)
            } else if hovering {
                // Follow the pointer over frames that are already here.
                Some(Duration::from_millis(16))
            } else {
                decoder.as_ref().map(|_| Duration::from_secs(15))
            };
            let work = if let Some(work) = pending.take() {
                Some(work)
            } else if let Some(timeout) = timeout {
                match rx.recv_timeout(timeout) {
                    Ok(work) => Some(work),
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    Err(_) if missing.is_none() && plan.is_empty() => {
                        if !hovering {
                            decoder = None;
                            store.pictures.lock().unwrap().frames.clear();
                            if let Some(strip) = &mut strip {
                                strip.at = None;
                            }
                        }
                        continue;
                    }
                    Err(_) => None,
                }
            } else if let Ok(work) = rx.recv() {
                Some(work)
            } else {
                break;
            };
            let (job, seek) = match work {
                Some(Work::Prepare {
                    index,
                    origin,
                    duration,
                }) => {
                    if library.is_none() {
                        continue;
                    }
                    if index.is_some() {
                        *store.pictures.lock().unwrap() = Pictures::default();
                    }
                    plan = overview_plan(index.as_deref(), origin, duration);
                    strip = index.map(|index| Strip {
                        buffer: store.clone(),
                        index,
                        origin,
                        at: None,
                        absent: Vec::new(),
                        failures: 0,
                        pointer: 0,
                        backward: false,
                        slow: false,
                    });
                    pause = Duration::from_millis(if decoder.is_some() { 12 } else { 100 });
                    continue;
                }
                Some(Work::Seek(job) | Work::Exact(job)) if job.stopped() => continue,
                Some(Work::Seek(job)) => (Some(job), false),
                Some(Work::Exact(job)) => (Some(job), true),
                None => (None, false),
            };
            if decoder.is_none()
                && let Some(lib) = &library
            {
                decoder = playback_mpv::PreviewDecoder::open(lib, &path, hardware).ok();
                if decoder.is_none() {
                    library = None;
                    plan.clear();
                }
            }
            if let Some(job) = job {
                pause = Duration::from_millis(100);
                if !seek
                    && let (Some(d), Some(strip)) = (&decoder, &mut strip)
                    && strip.usable()
                    && let Some(i) = strip.frame(job.sample)
                {
                    let back = strip.follow().is_some() && strip.slow && strip.backward;
                    let ready = match strip.picture(i) {
                        Some(image) => Ok(Some(image)),
                        None => match strip.approach(d, i, back, || !job.stopped()) {
                            Ok(false) => continue,
                            Ok(true) => Ok(strip.picture(i)),
                            Err(e) => Err(e),
                        },
                    };
                    match ready {
                        Ok(Some(image)) => {
                            reply(&job, Ok(image));
                            continue;
                        }
                        Ok(None) => {
                            match strip.play(d, strip.reach(i), Some(job), &rx, reply) {
                                Ok(work) => pending = work,
                                Err(work) => {
                                    pending = work;
                                    decoder = None;
                                }
                            }
                            continue;
                        }
                        Err(_) => {}
                    }
                }
                if let Some(strip) = &mut strip {
                    strip.at = None;
                }
                let result = decode_thumb(&mut decoder, ffmpeg.as_deref(), &path, &job);
                reply(&job, result);
            } else if let (Some(d), Some(strip), Some((from, end))) =
                (&decoder, &mut strip, missing)
            {
                match strip.approach(d, from, false, || rx.is_empty() && store.hover().is_some()) {
                    Ok(true) => match strip.play(d, end, None, &rx, reply) {
                        Ok(work) => pending = work,
                        Err(work) => {
                            pending = work;
                            decoder = None;
                        }
                    },
                    Ok(false) => {}
                    Err(_) => strip.failures += 1,
                }
            } else if let (Some(d), Some(key)) = (decoder.as_ref(), plan.pop_front()) {
                if let Some(strip) = &mut strip {
                    strip.at = None;
                }
                let start = Instant::now();
                match prefetch(d, &store, key, strip.as_ref(), &rx) {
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
    /// The placeholder is a few frames off, while the pointer is moving.
    pub close: bool,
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
        if let Some(worker) = &self.worker {
            worker.buffer.hover.store(NO_HOVER, Ordering::Release);
        }
        self.desired = None;
        self.last_key = None;
        self.placeholder = false;
        self.unavailable = false;
    }
    /// Decode previews with the current settings from now on.
    pub fn reopen(&mut self) {
        self.cancel_hover();
        self.worker = None;
    }
    pub fn stop_wave(&mut self) {
        if let Some((_, cancel)) = self.waveform_job.take() {
            cancel.store(true, Ordering::Release)
        }
        self.wave_error = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quality {
    Thumbnail,
    Full { hardware: bool },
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
        std::thread::sleep(Duration::from_millis(3));
    }
    reader.join().map_err(|_| "Decoder stopped")?
}

fn frame(
    ffmpeg: &Path,
    path: &Path,
    time: i64,
    quality: Quality,
    cancel: &AtomicBool,
) -> Result<ColorImage, String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-v", "error"]);
    match quality {
        Quality::Thumbnail => cmd.args(["-threads", "2"]),
        Quality::Full { hardware: true } => cmd.args(["-hwaccel", ffmpeg_worker::HWACCEL]),
        Quality::Full { hardware: false } => &mut cmd,
    };
    cmd.args(["-ss", &format!("{:.6}", time.max(0) as f64 / 1e6), "-i"])
        .arg(media_index::safe_input_arg(path))
        .args(["-map", "0:v:0", "-frames:v", "1", "-an", "-sn"]);
    if quality == Quality::Thumbnail {
        cmd.args([
            "-vf",
            "scale=168:96:force_original_aspect_ratio=decrease:flags=fast_bilinear",
        ]);
    } else {
        // The default is a shortcut that repeats colour samples, which shows as
        // blocky edges, and that depends on the decoder's pixel layout.
        cmd.args(["-sws_flags", "bicubic+accurate_rnd+full_chroma_int"]);
    }
    // Uncompressed: packing a 4K frame into a PNG for the pipe takes longer
    // than decoding it.
    cmd.args(["-f", "image2pipe", "-c:v", "pam", "pipe:1"]);
    let image = decode(cmd, cancel, |pipe| {
        let mut data = Vec::new();
        pipe.take(512 * 1024 * 1024)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        read_pam(&data).ok_or_else(|| "Unable to decode this media".into())
    });
    if image.is_err()
        && quality == (Quality::Full { hardware: true })
        && !cancel.load(Ordering::Acquire)
    {
        return frame(
            ffmpeg,
            path,
            time,
            Quality::Full { hardware: false },
            cancel,
        );
    }
    image
}

/// Grey or RGB, with or without alpha, at 8 or 16 bits.
fn read_pam(data: &[u8]) -> Option<ColorImage> {
    const END: &[u8] = b"ENDHDR\n";
    let end = data.windows(END.len()).position(|w| w == END)?;
    let header = std::str::from_utf8(&data[..end]).ok()?;
    let field = |name: &str| -> Option<usize> {
        let mut lines = header.lines().filter_map(|l| l.split_once(' '));
        lines.find(|(key, _)| *key == name)?.1.trim().parse().ok()
    };
    let (w, h, depth) = (field("WIDTH")?, field("HEIGHT")?, field("DEPTH")?);
    let max = field("MAXVAL")?;
    let bytes = match max {
        255 => 1,
        65535 => 2,
        _ => return None,
    };
    let pixels = &data[end + END.len()..];
    let row = depth.checked_mul(bytes)?;
    if !(1..=4).contains(&depth) || pixels.len() != w.checked_mul(h)?.checked_mul(row)? {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for pixel in pixels.chunks_exact(row) {
        let at = |i: usize| {
            if bytes == 1 {
                pixel[i]
            } else {
                let wide = u32::from(pixel[i * 2]) << 8 | u32::from(pixel[i * 2 + 1]);
                ((wide + 128) / 257) as u8
            }
        };
        let grey = depth < 3;
        rgba.extend([at(0), at(usize::from(!grey)), at(if grey { 0 } else { 2 })]);
        rgba.push(if depth % 2 == 0 { at(depth - 1) } else { 255 });
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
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
            for &pair in raw[..n].as_chunks::<2>().0 {
                let bin = (index / stride).min(N - 1);
                let amp = i16::from_le_bytes(pair).unsigned_abs();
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
                self.settings.hardware_decode,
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
        if let Some(worker) = &p.worker {
            worker.buffer.hover.store(time, Ordering::Release);
        }
        p.placeholder = false;
        p.close = false;
        let first_hover = p.desired.is_none();
        let slow = p
            .desired
            .is_some_and(|(t, _)| t != time && t.abs_diff(time) <= SLOW_MOVE_US);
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
            && matches!(active.sample, Sample::Exact(t) if t.abs_diff(time) > 4 * SLOW_MOVE_US)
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
        // While a slow move is ahead of the decoder, stay with the last frame
        // instead of jumping back to the keyframe.
        let close = p
            .worker
            .as_ref()
            .filter(|_| indexed.is_some() && !p.unavailable)
            .and_then(|w| {
                let pictures = &w.buffer.pictures.lock().unwrap().frames;
                [
                    pictures.range(..time).next_back(),
                    pictures.range(time..).next(),
                ]
                .into_iter()
                .flatten()
                .map(|(&t, _)| t)
                .min_by_key(|t| t.abs_diff(time))
                .filter(|t| t.abs_diff(time) <= SLOW_MOVE_US)
            })
            .and_then(|t| p.cached(ctx, Sample::Exact(t)));
        p.close = close.is_some();
        let current = close.or_else(|| p.cached(ctx, key));
        let missing = current.is_none();
        // Keep the last key visible across a nearby GOP boundary for a few
        // frames. Never bridge a jump, a new hover, or a change of file.
        let placeholder = if !missing {
            if !p.close {
                p.last_key = Some((key, time, Instant::now()));
            }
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
                let map = &w.buffer.pictures.try_lock().ok()?.keys;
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
            if !first_hover && !slow && age < delay {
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
                self.settings.hardware_decode,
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
        let quality = Quality::Full {
            hardware: self.settings.hardware_decode,
        };
        self.previews.capturing = true;
        self.player.capture_error = None;
        std::thread::spawn(move || {
            let result =
                frame(&ff, &path, time, quality, &AtomicBool::new(false)).and_then(|img| {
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
        let pictures = self.worker.as_ref()?.buffer.pictures.lock().unwrap();
        let image = match sample {
            Sample::Key(t) => pictures.keys.get(&t).or_else(|| pictures.frames.get(&t)),
            Sample::Exact(t) => pictures.frames.get(&t),
            Sample::Unindexed(_) => None,
        }?
        .clone();
        drop(pictures);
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
        // Move over the timeline at three frames a refresh, as when looking for
        // an exact cut on a zoomed timeline, and count the exact pictures.
        for backward in [false, true] {
            s.previews.reset();
            s.prepare_previews();
            std::thread::sleep(Duration::from_secs(3));
            let index = s.current_index.clone().unwrap();
            let (mut exact, mut first, mut longest, mut run) = (0, 0, 0, 0);
            for i in 0..180 {
                let step = if backward { 200 - i } else { i };
                let t = pb_secs(&index, index.len() / 3 + 20 + step * 3, 0).unwrap();
                let next = Instant::now() + Duration::from_millis(16);
                let mut found = false;
                while Instant::now() < next {
                    found |= tick(&mut s, t) && !s.previews.placeholder;
                    std::thread::sleep(Duration::from_millis(1));
                }
                exact += usize::from(found);
                if found && first == 0 {
                    first = i;
                }
                run = if found { 0 } else { run + 1 };
                longest = longest.max(run);
            }
            eprintln!(
                "glide backward={backward} exact={exact}/180, first after {first}, longest wait {longest}"
            );
            s.previews.cancel_hover();
        }
    }

    #[test]
    fn raw_frames_are_read_in_every_layout_ffmpeg_writes() {
        let read = |depth: usize, max: u32, pixels: &[u8]| {
            let head =
                format!("P7\nWIDTH 1\nHEIGHT 1\nDEPTH {depth}\nMAXVAL {max}\nTUPLTYPE X\nENDHDR\n");
            read_pam(&[head.as_bytes(), pixels].concat())
        };
        let rgba = |p| Some(ColorImage::from_rgba_unmultiplied([1, 1], p));
        assert_eq!(read(1, 255, &[9]), rgba(&[9, 9, 9, 255]));
        assert_eq!(read(2, 255, &[9, 40]), rgba(&[9, 9, 9, 40]));
        assert_eq!(read(3, 255, &[1, 2, 3]), rgba(&[1, 2, 3, 255]));
        assert_eq!(read(4, 255, &[1, 2, 3, 4]), rgba(&[1, 2, 3, 4]));
        let wide = [0, 200, 128, 0, 255, 255];
        assert_eq!(read(3, 65535, &wide), rgba(&[1, 128, 255, 255]));
        // Cut short, or not a layout FFmpeg writes.
        assert_eq!(read(3, 255, &[1, 2]), None);
        assert_eq!(read(3, 1023, &[1, 2, 3]), None);
        assert_eq!(read_pam(b"P7\nWIDTH 1"), None);
    }

    #[test]
    fn frames_around_the_pointer_are_kept_and_the_farthest_dropped() {
        let mut pictures = Pictures::default();
        let image = Arc::new(ColorImage::from_rgb([1, 1], &[0, 0, 0]));
        for t in 0..HOVER_FRAMES as i64 + 50 {
            pictures.keep(t, image.clone(), 500);
        }
        assert_eq!(pictures.frames.len(), HOVER_FRAMES);
        // The oldest are farther from 500 than the newest.
        assert_eq!(*pictures.frames.keys().next().unwrap(), 50);
        for t in 1000..1100 {
            pictures.keep(t, image.clone(), 1050);
        }
        assert_eq!(pictures.frames.len(), HOVER_FRAMES);
        assert_eq!(*pictures.frames.keys().next().unwrap(), 150);
        assert!(pictures.frames.contains_key(&1099));
    }

    #[test]
    fn hovering_fills_in_every_frame_around_the_pointer() {
        let tools = discover_tools();
        let Some(mpv) = tools.libmpv.clone() else {
            assert!(std::env::var_os("VIDE_REQUIRE_LIBMPV").is_none());
            return;
        };
        let src = std::env::temp_dir().join(format!("vide-hover-{}.mp4", std::process::id()));
        assert!(
            Command::new(tools.ffmpeg.as_ref().unwrap())
                .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
                .arg("testsrc2=s=640x360:r=30:d=4")
                .args(["-c:v", "libx264", "-g", "50", "-bf", "2"])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        let index = build_frame_index(
            tools.ffprobe.as_ref().unwrap(),
            &src,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(index.len(), 120);
        let ctx = egui::Context::default();
        let mut s = AppState::for_ui_test();
        s.tools = tools;
        s.snapshot.path = Some(src.clone());
        s.snapshot.duration_secs = 4.;
        s.snapshot.video_width = 640;
        s.playback_origin_us = index.first_pts_us();
        s.current_index = Some(Arc::new(index));
        s.prepare_previews();
        let deadline = Instant::now() + Duration::from_secs(30);
        let frames = |s: &AppState| {
            let worker = s.previews.worker.as_ref().unwrap();
            worker.buffer.pictures.lock().unwrap().frames.clone()
        };
        while s.preview(&ctx, 2.).is_none() || frames(&s).len() < 120 {
            assert!(Instant::now() < deadline, "{} frames", frames(&s).len());
            while let Ok(BgMessage::Preview(result)) = s.bg_rx.try_recv() {
                s.receive_preview(result);
            }
            s.previews.begin(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        // Any frame is there at once, and is the picture a seek would give.
        let seeker = playback_mpv::PreviewDecoder::open(&mpv, &src, false).unwrap();
        let kept = frames(&s);
        for (i, (&time, image)) in kept.iter().enumerate() {
            let secs = time as f64 / 1e6;
            assert!((secs - i as f64 / 30.).abs() < 0.001);
            assert!(s.preview(&ctx, secs).is_some() && !s.previews.placeholder);
            if i % 9 == 0 {
                let exact = seeker.seek(secs, true).unwrap();
                let exact = ColorImage::from_rgb(exact.size, &exact.rgb);
                // Hardware and software decoders may round differently.
                let off = exact.as_raw().iter().zip(image.as_raw());
                let off: u64 = off.map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
                assert!(off / (exact.as_raw().len() as u64) < 2, "frame {i}");
            }
        }
        s.previews.reset();
        drop(seeker);
        for _ in 0..50 {
            // The decoder thread closes the file on its own time.
            if std::fs::remove_file(&src).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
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
            .pictures
            .lock()
            .unwrap()
            .keys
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
        let thumb = frame(&ff, &src, 300000, Quality::Thumbnail, &cancel).unwrap();
        assert!(thumb.width() <= 168 && thumb.height() <= 96);
        let full = frame(&ff, &src, 300000, Quality::Full { hardware: true }, &cancel).unwrap();
        let software = Quality::Full { hardware: false };
        // The same picture either way. Graphics cards hand it over in another pixel layout, which
        // may round a colour differently.
        let plain = frame(&ff, &src, 300000, software, &cancel).unwrap();
        assert_eq!(full.size, plain.size);
        let off = full
            .as_raw()
            .iter()
            .zip(plain.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        // TEMPORARY: find out where macOS differs.
        if cfg!(target_os = "macos") {
            let raw = |hw: bool, ss: &str, vf: &str, fmt: &str| {
                let mut c = Command::new(&ff);
                c.args(["-nostdin", "-v", "error"]);
                if hw {
                    c.args(["-hwaccel", "videotoolbox"]);
                }
                c.args(["-ss", ss, "-i"]).arg(&src);
                c.args(["-frames:v", "1", "-an", "-vf", vf]);
                c.args(["-sws_flags", "bicubic+accurate_rnd+full_chroma_int"]);
                c.args(["-pix_fmt", fmt, "-f", "rawvideo", "pipe:1"]);
                c.output().unwrap().stdout
            };
            let cmp = |what: &str, a: &[u8], b: &[u8]| {
                let d: Vec<u8> = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).collect();
                let max = d.iter().max();
                let many = d.iter().filter(|d| **d > 2).count();
                eprintln!(
                    "DIAG {what}: {}/{} max {max:?} over2 {many}",
                    a.len(),
                    b.len()
                );
            };
            let sw = raw(false, "0.3", "null", "yuv420p");
            let hw = raw(true, "0.3", "null", "yuv420p");
            let y = 320 * 180;
            cmp("yuv Y", &hw[..y], &sw[..y]);
            cmp("yuv UV", &hw[y..], &sw[y..]);
            for ss in ["0.2", "0.234", "0.267", "0.334", "0.367", "0.4"] {
                cmp(ss, &hw, &raw(false, ss, "null", "yuv420p"));
            }
            let rgb = raw(false, "0.3", "null", "rgb24");
            for (what, hw, vf) in [
                ("sw nv12", false, "format=nv12"),
                ("hw", true, "null"),
                ("hw 420p", true, "format=yuv420p"),
                ("hw left", true, "setparams=chroma_location=left"),
                ("hw unspec", true, "setparams=chroma_location=unspecified"),
                ("sw left", false, "setparams=chroma_location=left"),
            ] {
                cmp(what, &raw(hw, "0.3", vf, "rgb24"), &rgb);
            }
            for hw in [false, true] {
                let mut c = Command::new(&ff);
                c.args(["-nostdin", "-hide_banner"]);
                if hw {
                    c.args(["-hwaccel", "videotoolbox"]);
                }
                c.args(["-ss", "0.3", "-i"]).arg(&src);
                c.args([
                    "-frames:v",
                    "1",
                    "-an",
                    "-vf",
                    "showinfo",
                    "-f",
                    "null",
                    "-",
                ]);
                let log = c.output().unwrap().stderr;
                for l in String::from_utf8_lossy(&log).lines() {
                    if l.contains("showinfo") || l.contains("ideotoolbox") {
                        eprintln!("DIAG hw={hw} {l}");
                    }
                }
            }
        }
        assert!(off <= Some(2), "a colour is off by {off:?}");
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
        // Go through FFmpeg, which answers one request at a time.
        s.tools.libmpv = None;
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
        assert!(frame(&ff, &src, 0, Quality::Thumbnail, &cancel).is_err());
        for f in std::fs::read_dir(&dir).unwrap() {
            std::fs::remove_file(f.unwrap().path()).unwrap()
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
