//! A second, silent player for the pictures around the playhead.
//!
//! Showing the frame before the current one costs the main player a whole seek: it decodes again
//! from the previous keyframe, often hundreds of frames away. This player decodes a run of
//! frames once, ahead of time, and draws each of them where its owner says. It has the main
//! player's renderer and settings, so the pictures are the same to the pixel.
//!
//! It belongs to the thread that draws, and none of its calls waits for the decoder.
use crate::{
    NativeDisplay,
    backend::{ProcAddrBridge, gl_get_proc_address, set_opt},
    ffi::*,
};
use media_core::VideoFitMode;
use std::{
    ffi::{CString, c_void},
    path::Path,
    ptr,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread::{self, Thread},
    time::{Duration, Instant},
};

/// How long a file may take to open or a seek to land, and how long the next frame may take.
const SEEK_LIMIT: Duration = Duration::from_secs(5);
const FRAME_LIMIT: Duration = Duration::from_secs(1);
/// `pump` waits for the next frame no longer than this. While frames flow, one takes about 1 ms.
const FLOW: Duration = Duration::from_millis(4);
/// An exact seek shows the first frame that starts no earlier than this before its target.
const SEEK_TOLERANCE: f64 = 0.005;

/// Where to seek to land exactly on the frame at `time`, `gap` seconds after the frame before.
/// Above 100 fps the frame before is within mpv's tolerance of the plain target.
pub fn exact_target(time: f64, gap: f64) -> f64 {
    time + (SEEK_TOLERANCE - gap / 2.0).max(0.0)
}

/// What decides how a picture looks. Must match the main player.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub hardware_decode: bool,
    pub rotation: i32,
    pub fit: VideoFitMode,
}

/// What the pictures are drawn with.
pub enum Canvas {
    /// The OpenGL context current on this thread, now and in every later call.
    OpenGl {
        resolver: Box<dyn Fn(&str) -> *const c_void + Send + Sync>,
        display: Option<NativeDisplay>,
    },
    Memory,
}

/// Where one picture goes.
pub enum Target<'a> {
    Framebuffer {
        id: i32,
        width: i32,
        height: i32,
    },
    /// Rows of 4 bytes per pixel (red, green, blue, unused).
    Pixels {
        rows: &'a mut [u8],
        width: usize,
        height: usize,
    },
    /// Nobody needs this one.
    Nowhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// No run was asked for since the last one ended.
    Idle,
    Working,
    /// Every frame of the run has been drawn, and mpv confirmed which one was last.
    Done,
}

struct Wake {
    raised: AtomicBool,
    /// Whether the drawing thread waits in `pump`.
    waiting: AtomicBool,
    drawer: Thread,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// From mpv's threads: an event or a picture is waiting.
unsafe extern "C" fn raise(wake: *mut c_void) {
    let wake = unsafe { &*wake.cast::<Wake>() };
    if wake.raised.swap(true, SeqCst) {
        return;
    }
    if wake.waiting.load(SeqCst) {
        wake.drawer.unpark();
    } else {
        (wake.wake)();
    }
}

/// How far mpv is with a command. Only what it reports after `Started` belongs to it; before
/// that, a file may still end or a seek land that came earlier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Sent,
    Accepted,
    Started,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Closed,
    Opening(Step),
    Idle,
    Seeking(Step),
    /// The seek is done; the position has to confirm where it led before anything is drawn.
    Landed,
    Stepping,
    /// All drawn; the position mpv ended on has to confirm the count.
    Checking,
}

pub struct FrameSource {
    api: MpvApi,
    handle: *mut mpv_handle,
    render: *mut mpv_render_context,
    // Both outlive the handles, which `drop` frees before the fields.
    wake: Box<Wake>,
    _loader: Option<Box<ProcAddrBridge>>,
    stage: Stage,
    /// Number of the last command whose answer matters.
    asked: u64,
    /// Positions of the frames of this run, and how far mpv may be off when it confirms one.
    times: Vec<f64>,
    within: f64,
    /// Where to seek for the keyframe the run begins with, and whether such seeks go wrong in
    /// this file.
    inside: Option<f64>,
    misses: bool,
    drawn: usize,
    /// When the run last got ahead.
    moved: Instant,
    deadline: Instant,
}

impl Drop for FrameSource {
    fn drop(&mut self) {
        unsafe {
            if !self.render.is_null() {
                (self.api.render_context_free)(self.render);
            }
            (self.api.terminate_destroy)(self.handle);
        }
    }
}

impl FrameSource {
    /// `wake` is called from mpv's threads and has to lead to a call of `pump`.
    pub fn new(
        library: &Path,
        canvas: Canvas,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let api = MpvApi::load(library)?;
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("mpv_create returned null".into());
        }
        let mut this = Self {
            api,
            handle,
            render: ptr::null_mut(),
            wake: Box::new(Wake {
                raised: AtomicBool::new(false),
                waiting: AtomicBool::new(false),
                drawer: thread::current(),
                wake: Box::new(wake),
            }),
            _loader: None,
            stage: Stage::Closed,
            asked: 0,
            times: Vec::new(),
            within: 0.0,
            inside: None,
            misses: false,
            drawn: 0,
            moved: Instant::now(),
            deadline: Instant::now(),
        };
        for (name, value) in [
            ("vo", "libmpv"),
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("pause", "yes"),
            ("keep-open", "yes"),
            ("audio", "no"),
            ("sub", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
            ("audio-display", "no"),
            ("resume-playback", "no"),
            ("rebase-start-time", "yes"),
            ("sws-fast", "yes"),
            ("dither-size-fruit", "5"),
            ("vd-lavc-threads", "0"),
            // Every frame as soon as it is decoded, and all of them.
            ("untimed", "yes"),
            ("framedrop", "no"),
            ("hr-seek", "yes"),
            ("hr-seek-framedrop", "yes"),
            ("hr-seek-demuxer-offset", "0"),
            // Runs are read once; the system caches the file.
            ("cache", "no"),
            // Going on after such a pause, mpv would forget how many steps are left.
            ("cache-pause", "no"),
            ("demuxer-max-bytes", "8MiB"),
            ("demuxer-readahead-secs", "0"),
            // The decoder goes on while the drawing thread waits for the display.
            ("vd-queue-enable", "yes"),
            ("vd-queue-max-samples", "32"),
            ("vd-queue-max-bytes", "64MiB"),
        ] {
            set_opt(&this.api, handle, name, value);
        }
        this.check(unsafe { (this.api.initialize)(handle) })?;
        this.create_renderer(canvas)?;
        let wake = (&raw const *this.wake).cast_mut().cast();
        unsafe {
            (this.api.set_wakeup_callback)(handle, Some(raise), wake);
            (this.api.render_context_set_update_callback)(this.render, Some(raise), wake);
        }
        Ok(this)
    }

    fn create_renderer(&mut self, canvas: Canvas) -> Result<(), String> {
        let mut gl;
        let mut params = Vec::with_capacity(4);
        let mut param = |type_, data| params.push(mpv_render_param { type_, data });
        match canvas {
            Canvas::Memory => param(
                MPV_RENDER_PARAM_API_TYPE,
                c"sw".as_ptr().cast_mut().cast::<c_void>(),
            ),
            Canvas::OpenGl { resolver, display } => {
                let loader = self
                    ._loader
                    .insert(Box::new(ProcAddrBridge { resolver }))
                    .as_mut();
                gl = mpv_opengl_init_params {
                    get_proc_address: Some(gl_get_proc_address),
                    get_proc_address_ctx: (&raw mut *loader).cast(),
                };
                param(
                    MPV_RENDER_PARAM_API_TYPE,
                    c"opengl".as_ptr().cast_mut().cast(),
                );
                param(MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, (&raw mut gl).cast());
                match display {
                    Some(NativeDisplay::X11(d)) => param(MPV_RENDER_PARAM_X11_DISPLAY, d),
                    Some(NativeDisplay::Wayland(d)) => param(MPV_RENDER_PARAM_WL_DISPLAY, d),
                    None => {}
                }
            }
        }
        param(MPV_RENDER_PARAM_INVALID, ptr::null_mut());
        let code = unsafe {
            (self.api.render_context_create)(&mut self.render, self.handle, params.as_mut_ptr())
        };
        self.check(code)
    }

    /// Open `file` instead of the current one. Runs asked for meanwhile start once it is open.
    pub fn open(&mut self, file: &Path, look: &Look) -> Result<(), String> {
        let (panscan, unscaled) = match look.fit {
            VideoFitMode::Fit => ("0", "no"),
            VideoFitMode::Fill => ("1", "no"),
            VideoFitMode::Original => ("0", "yes"),
        };
        for (name, value) in [
            ("pause", "yes"),
            (
                "hwdec",
                if look.hardware_decode {
                    "auto-safe"
                } else {
                    "no"
                },
            ),
            ("video-rotate", &look.rotation.to_string()),
            ("panscan", panscan),
            ("video-unscaled", unscaled),
        ] {
            self.send(&["set", name, value], 0)?;
        }
        self.times.clear();
        self.misses = false;
        self.asked += 1;
        self.send(
            &["loadfile", &file.to_string_lossy(), "replace"],
            self.asked,
        )?;
        self.stage = Stage::Opening(Step::Sent);
        self.deadline = Instant::now() + SEEK_LIMIT;
        Ok(())
    }

    /// Let go of the file and of the decoder's memory.
    pub fn close(&mut self) {
        self.times.clear();
        self.stage = Stage::Closed;
        let _ = self.send(&["stop"], 0);
    }

    pub fn is_open(&self) -> bool {
        self.stage != Stage::Closed
    }

    /// Draw the consecutive frames at these playback positions, `gap` seconds apart. Takes the
    /// place of the run before.
    ///
    /// If the first one is a keyframe, `inside` is a position late in its group of frames. mpv
    /// seeks earlier than told by the length of the audio's lead-in, so an exact seek to a
    /// keyframe often decodes the whole group before it for nothing.
    pub fn run(&mut self, times: Vec<f64>, gap: f64, inside: Option<f64>) -> Result<(), String> {
        if times.is_empty() || self.stage == Stage::Closed {
            return Err("Nothing to draw".into());
        }
        self.times = times;
        self.within = gap / 2.0;
        self.inside = inside.filter(|_| !self.misses);
        self.drawn = 0;
        if !matches!(self.stage, Stage::Opening(_)) {
            self.seek()?;
        }
        Ok(())
    }

    /// Forget the current run. A decoder on its way to the first frame stops at once.
    pub fn cancel(&mut self) {
        if self.times.is_empty() {
            return;
        }
        self.times.clear();
        if matches!(
            self.stage,
            Stage::Seeking(_) | Stage::Landed | Stage::Stepping
        ) {
            let _ = self.send(&["set", "pause", "yes"], 0);
            let _ = self.send(&["seek", "0", "absolute+keyframes"], 0);
        }
        if !matches!(self.stage, Stage::Opening(_)) {
            self.stage = Stage::Idle;
        }
    }

    fn seek(&mut self) -> Result<(), String> {
        let (target, how) = match self.inside {
            Some(inside) => (inside, "absolute+keyframes"),
            None => (
                exact_target(self.times[0], self.within * 2.0),
                "absolute+exact",
            ),
        };
        // Pausing also ends the steps of the run before.
        self.send(&["set", "pause", "yes"], 0)?;
        self.asked += 1;
        self.send(&["seek", &format!("{target:.6}"), how], self.asked)?;
        self.stage = Stage::Seeking(Step::Sent);
        self.deadline = Instant::now() + SEEK_LIMIT;
        Ok(())
    }

    /// Draw what is ready, and while frames keep coming what follows before `until`. `target`
    /// says where the nth frame of the run goes. After an error none of the run's pictures can
    /// be trusted, and the file has to be opened again.
    pub fn pump<'a>(
        &mut self,
        until: Instant,
        mut target: impl FnMut(usize) -> Target<'a>,
    ) -> Result<Progress, String> {
        loop {
            self.wake.raised.store(false, SeqCst);
            while let Some(event) = self.next_event()? {
                match event {
                    Event::Landed => {
                        self.stage = Stage::Landed;
                        self.moved = Instant::now();
                        self.deadline = self.moved + FRAME_LIMIT;
                        self.ask_position()?;
                    }
                    Event::Position(at) => {
                        let last = self.stage == Stage::Checking;
                        let expected = if last {
                            self.times.last()
                        } else {
                            self.times.first()
                        };
                        let there = expected.is_some_and(|t| (at - t).abs() < self.within);
                        if there && last {
                            self.stage = Stage::Idle;
                            self.times.clear();
                            return Ok(Progress::Done);
                        } else if there {
                            // mpv waits for the first picture to be taken before it reports the
                            // seek done, so the one it holds is the first of the run.
                            self.drawn = 0;
                            self.draw(&mut target)?;
                            self.stage = Stage::Stepping;
                            for _ in 1..self.times.len() {
                                self.send(&["frame-step"], 0)?;
                            }
                            self.check_when_drawn()?;
                        } else if !last && self.inside.take().is_some() {
                            // The keyframe seek led elsewhere. An exact one can't.
                            self.misses = true;
                            self.seek()?;
                        } else {
                            return Err(format!("Expected the frame at {expected:?}, got {at}"));
                        }
                    }
                }
            }
            if !self.picture_waits() {
                if self.wait(until) {
                    continue;
                }
                break;
            }
            if self.stage == Stage::Stepping && self.is_new()? {
                self.draw(&mut target)?;
                self.check_when_drawn()?;
            } else {
                self.skip()?;
            }
        }
        match self.stage {
            Stage::Closed | Stage::Idle => Ok(Progress::Idle),
            Stage::Opening(_) if self.times.is_empty() => Ok(Progress::Idle),
            _ if Instant::now() > self.deadline => Err("The decoder timed out".into()),
            _ => Ok(Progress::Working),
        }
    }

    /// Wait for the next frame of a run in full flow. False when it is not worth it.
    fn wait(&self, until: Instant) -> bool {
        let now = Instant::now();
        let until = until.min(self.moved + FLOW);
        if !matches!(
            self.stage,
            Stage::Landed | Stage::Stepping | Stage::Checking
        ) || now >= until
        {
            return false;
        }
        self.wake.waiting.store(true, SeqCst);
        if !self.wake.raised.load(SeqCst) {
            thread::park_timeout(until - now);
        }
        self.wake.waiting.store(false, SeqCst);
        true
    }

    /// When `pump` has to be called again even if nothing wakes the owner.
    pub fn deadline(&self) -> Option<Instant> {
        (!self.times.is_empty()).then_some(self.deadline)
    }

    fn draw<'a>(&mut self, target: &mut impl FnMut(usize) -> Target<'a>) -> Result<(), String> {
        self.render(target(self.drawn))?;
        self.drawn += 1;
        self.moved = Instant::now();
        self.deadline = self.moved + FRAME_LIMIT;
        Ok(())
    }

    fn check_when_drawn(&mut self) -> Result<(), String> {
        if self.drawn < self.times.len() {
            return Ok(());
        }
        self.stage = Stage::Checking;
        self.ask_position()
    }

    fn ask_position(&mut self) -> Result<(), String> {
        self.asked += 1;
        self.check(unsafe {
            (self.api.get_property_async)(
                self.handle,
                self.asked,
                c"time-pos".as_ptr(),
                MPV_FORMAT_DOUBLE,
            )
        })
    }

    /// The next event that matters to the current run.
    fn next_event(&mut self) -> Result<Option<Event>, String> {
        loop {
            let event = unsafe { &*(self.api.wait_event)(self.handle, 0.0) };
            let answered = event.reply_userdata == self.asked;
            match (event.event_id, self.stage) {
                (MPV_EVENT_NONE, _) => return Ok(None),
                (MPV_EVENT_SHUTDOWN, _) => return Err("The decoder shut down".into()),
                (MPV_EVENT_COMMAND_REPLY, stage) if answered => {
                    self.check(event.error)?;
                    match stage {
                        Stage::Opening(_) => self.stage = Stage::Opening(Step::Accepted),
                        Stage::Seeking(_) => self.stage = Stage::Seeking(Step::Accepted),
                        _ => {}
                    }
                }
                (MPV_EVENT_START_FILE, Stage::Opening(Step::Accepted)) => {
                    self.stage = Stage::Opening(Step::Started)
                }
                (MPV_EVENT_FILE_LOADED, Stage::Opening(Step::Started)) => {
                    self.stage = Stage::Idle;
                    if !self.times.is_empty() {
                        self.seek()?;
                    }
                }
                (MPV_EVENT_SEEK, Stage::Seeking(Step::Accepted)) => {
                    self.stage = Stage::Seeking(Step::Started)
                }
                (MPV_EVENT_PLAYBACK_RESTART, Stage::Seeking(Step::Started)) => {
                    return Ok(Some(Event::Landed));
                }
                (MPV_EVENT_GET_PROPERTY_REPLY, Stage::Landed | Stage::Checking) if answered => {
                    self.check(event.error)?;
                    let property = event.data.cast::<mpv_event_property>();
                    if property.is_null()
                        || unsafe { (*property).format } != MPV_FORMAT_DOUBLE
                        || unsafe { (*property).data }.is_null()
                    {
                        return Err("No position".into());
                    }
                    let at = unsafe { *(*property).data.cast::<f64>() };
                    return Ok(Some(Event::Position(at)));
                }
                (
                    MPV_EVENT_END_FILE,
                    Stage::Closed | Stage::Opening(Step::Sent | Step::Accepted),
                ) => {}
                (MPV_EVENT_END_FILE, _) => return Err("The file ended".into()),
                _ => {}
            }
        }
    }

    fn picture_waits(&self) -> bool {
        (unsafe { (self.api.render_context_update)(self.render) }) & MPV_RENDER_UPDATE_FRAME != 0
    }

    /// Whether the waiting picture is a new frame, not the current one once more.
    fn is_new(&self) -> Result<bool, String> {
        let mut info = mpv_render_frame_info {
            flags: 0,
            target_time: 0,
        };
        self.check(unsafe {
            (self.api.render_context_get_info)(
                self.render,
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_NEXT_FRAME_INFO,
                    data: (&raw mut info).cast(),
                },
            )
        })?;
        Ok(info.flags & MPV_RENDER_FRAME_INFO_PRESENT != 0
            && info.flags & (MPV_RENDER_FRAME_INFO_REDRAW | MPV_RENDER_FRAME_INFO_REPEAT) == 0)
    }

    fn render(&self, target: Target) -> Result<(), String> {
        let (mut no, mut yes) = (0i32, 1i32);
        let mut fbo;
        let (mut size, mut stride);
        let mut params = vec![mpv_render_param {
            type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: (&raw mut no).cast(),
        }];
        let mut param = |type_, data| params.push(mpv_render_param { type_, data });
        match target {
            Target::Nowhere => return self.skip(),
            Target::Framebuffer { id, width, height } => {
                fbo = mpv_opengl_fbo {
                    fbo: id,
                    w: width,
                    h: height,
                    internal_format: 0,
                };
                param(MPV_RENDER_PARAM_OPENGL_FBO, (&raw mut fbo).cast());
                param(MPV_RENDER_PARAM_FLIP_Y, (&raw mut yes).cast());
            }
            Target::Pixels {
                rows,
                width,
                height,
            } => {
                if rows.len() < width * 4 * height {
                    return Err("The picture does not fit".into());
                }
                size = [width as i32, height as i32];
                stride = width * 4;
                param(MPV_RENDER_PARAM_SW_SIZE, size.as_mut_ptr().cast());
                param(
                    MPV_RENDER_PARAM_SW_FORMAT,
                    c"rgb0".as_ptr().cast_mut().cast(),
                );
                param(MPV_RENDER_PARAM_SW_STRIDE, (&raw mut stride).cast());
                param(MPV_RENDER_PARAM_SW_POINTER, rows.as_mut_ptr().cast());
            }
        }
        param(MPV_RENDER_PARAM_INVALID, ptr::null_mut());
        self.check(unsafe { (self.api.render_context_render)(self.render, params.as_mut_ptr()) })
    }

    /// Take the waiting picture without drawing it, so that mpv goes on.
    fn skip(&self) -> Result<(), String> {
        let mut yes = 1i32;
        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_SKIP_RENDERING,
                data: (&raw mut yes).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        self.check(unsafe { (self.api.render_context_render)(self.render, params.as_mut_ptr()) })
    }

    fn check(&self, code: i32) -> Result<(), String> {
        if code < 0 {
            Err(self.api.err_str(code))
        } else {
            Ok(())
        }
    }

    fn send(&self, args: &[&str], reply: u64) -> Result<(), String> {
        let args = args
            .iter()
            .map(|a| CString::new(*a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut pointers: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
        pointers.push(ptr::null());
        self.check(unsafe { (self.api.command_async)(self.handle, reply, pointers.as_ptr()) })
    }
}

enum Event {
    /// The seek is done.
    Landed,
    Position(f64),
}
