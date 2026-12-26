use crate::ffi::{
    MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR, MPV_EVENT_COMMAND_REPLY,
    MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_NONE, MPV_EVENT_PLAYBACK_RESTART,
    MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SEEK, MPV_EVENT_SHUTDOWN, MPV_EVENT_START_FILE,
    MPV_EVENT_VIDEO_RECONFIG, MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG, MPV_FORMAT_INT64,
    MPV_FORMAT_NONE, MPV_FORMAT_STRING, MPV_RENDER_FRAME_INFO_PRESENT,
    MPV_RENDER_FRAME_INFO_REDRAW, MPV_RENDER_FRAME_INFO_REPEAT, MPV_RENDER_PARAM_API_TYPE,
    MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, MPV_RENDER_PARAM_FLIP_Y, MPV_RENDER_PARAM_INVALID,
    MPV_RENDER_PARAM_NEXT_FRAME_INFO, MPV_RENDER_PARAM_OPENGL_FBO,
    MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, MPV_RENDER_PARAM_SKIP_RENDERING,
    MPV_RENDER_PARAM_WL_DISPLAY, MPV_RENDER_PARAM_X11_DISPLAY, MPV_RENDER_UPDATE_FRAME, MpvApi,
    mpv_event_end_file, mpv_event_property, mpv_event_start_file, mpv_handle, mpv_opengl_fbo,
    mpv_opengl_init_params, mpv_render_context, mpv_render_frame_info, mpv_render_param,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use media_core::{
    ChapterInfo, PlaybackBackend, PlaybackCommand, PlaybackError, PlaybackEvent, PlaybackSnapshot,
    PlaybackState, SeekMode, StepDirection, TrackInfo, TrackKind, VideoFitMode,
};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Seconds that mpv reads ahead in the file that plays, and in one that only waits.
const READ_AHEAD: &str = "20";
const READ_AHEAD_WAITING: &str = "1";

struct SendHandle(*mut mpv_handle);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

struct SendRenderCtx(*mut mpv_render_context);

/// Native display connection the GL context was created on (Linux only matters).
#[derive(Debug, Clone, Copy)]
pub enum NativeDisplay {
    /// Xlib `Display*`.
    X11(*mut c_void),
    /// `struct wl_display*`.
    Wayland(*mut c_void),
}
unsafe impl Send for SendRenderCtx {}
unsafe impl Sync for SendRenderCtx {}

struct UpdateCallbackState {
    core: Arc<CoreState>,
    wakeup: Box<dyn Fn() + Send + Sync>,
}

/// Seeks are numbered in the order mpv gets them. With a slow one under way, several may end
/// at once, with the picture of the last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seeks {
    pub sent: u64,
    /// The last one that has ended, and the position it led to.
    pub done: u64,
    pub led_to: f64,
}

/// The one place that decides when a seek reaches mpv.
///
/// While a seek is decoding, newer targets replace each other in `pending`. The latest one goes
/// out as soon as mpv reports the previous seek done (a new frame from the render callback, or
/// `PLAYBACK_RESTART`), or once the previous seek is older than `stale_after`, so a seek mpv
/// never reports can't stall scrubbing.
struct SeekGate {
    /// Numbers of the last seek given to mpv and of the last one it reported done, and the
    /// position that led to.
    sent: AtomicU64,
    done: AtomicU64,
    led_to: AtomicU64,
    /// Only sets the pace: any new frame clears it, even one that is not of this seek.
    in_flight: AtomicBool,
    pending: Mutex<Option<(f64, SeekMode)>>,
    last_sent: Mutex<(Instant, SeekMode)>,
}

impl SeekGate {
    fn new() -> Self {
        Self {
            sent: AtomicU64::new(0),
            done: AtomicU64::new(0),
            led_to: AtomicU64::new(0.0f64.to_bits()),
            in_flight: AtomicBool::new(false),
            pending: Mutex::new(None),
            last_sent: Mutex::new((Instant::now() - Duration::from_secs(1), SeekMode::Keyframe)),
        }
    }

    /// How long a seek may stay unreported before the next one replaces it. Exact seeks decode
    /// from the previous keyframe, so they get longer.
    fn stale_after(mode: SeekMode) -> Duration {
        match mode {
            SeekMode::Keyframe => Duration::from_millis(24),
            SeekMode::Accurate => Duration::from_millis(40),
        }
    }

    fn can_send_now(&self) -> bool {
        if !self.in_flight.load(Ordering::Acquire) {
            return true;
        }
        let (at, mode) = *self.last_sent.lock();
        at.elapsed() >= Self::stale_after(mode)
    }

    /// Number the next seek.
    fn mark_sent(&self, mode: SeekMode) -> u64 {
        self.in_flight.store(true, Ordering::Release);
        *self.last_sent.lock() = (Instant::now(), mode);
        self.sent.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn send(
        &self,
        api: &MpvApi,
        handle: *mut mpv_handle,
        target: f64,
        mode: SeekMode,
    ) -> Result<(), PlaybackError> {
        let flags = match mode {
            SeekMode::Keyframe => "absolute+keyframes",
            SeekMode::Accurate => "absolute+exact",
        };
        dispatch_seek(api, handle, self.mark_sent(mode), target.max(0.0), flags)
    }

    /// A new seek target from the UI: send it now, or keep it as the pending one.
    fn submit(
        &self,
        api: &MpvApi,
        handle: *mut mpv_handle,
        target: f64,
        mode: SeekMode,
    ) -> Result<(), PlaybackError> {
        if self.can_send_now() {
            *self.pending.lock() = None;
            self.send(api, handle, target, mode)
        } else {
            *self.pending.lock() = Some((target, mode));
            // Wake the event thread so it switches to its short timeout and flushes on time.
            unsafe { (api.wakeup)(handle) };
            Ok(())
        }
    }

    /// Send the pending seek if the previous one is done or stale. Returns true if one was sent.
    fn flush(&self, api: &MpvApi, handle: *mut mpv_handle) -> bool {
        if !self.can_send_now() {
            return false;
        }
        match self.pending.lock().take() {
            Some((target, mode)) => {
                let _ = self.send(api, handle, target, mode);
                true
            }
            None => false,
        }
    }

    /// mpv finished a seek, `at` this position.
    fn completed(&self, api: &MpvApi, handle: *mut mpv_handle, number: u64, at: f64) {
        self.led_to.store(at.to_bits(), Ordering::Relaxed);
        self.done.fetch_max(number, Ordering::Release);
        self.in_flight.store(false, Ordering::Release);
        self.flush(api, handle);
    }

    fn has_pending(&self) -> bool {
        self.pending.lock().is_some()
    }

    fn busy(&self) -> bool {
        self.done.load(Ordering::Acquire) < self.sent.load(Ordering::Acquire) || self.has_pending()
    }

    fn reset(&self) {
        *self.pending.lock() = None;
        let sent = self.sent.load(Ordering::Acquire);
        self.done.store(sent, Ordering::Release);
        self.in_flight.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn on_mpv_render_update(cb_ctx: *mut c_void) {
    if cb_ctx.is_null() {
        return;
    }
    let state = unsafe { &*(cb_ctx as *const UpdateCallbackState) };
    let file = state.core.started.load(Ordering::Acquire);
    state.core.waiting_of.store(file, Ordering::Release);
    state.core.frame_dirty.store(true, Ordering::Release);
    // libmpv forbids calling the mpv API from this callback, so only mark the seek done here;
    // the UI thread sends any pending seek from `flush_pending_seek` when it wakes.
    state.core.seeks.in_flight.store(false, Ordering::Release);
    (state.wakeup)();
}

pub(crate) struct ProcAddrBridge {
    pub(crate) resolver: Box<dyn Fn(&str) -> *const c_void + Send + Sync>,
}

pub(crate) unsafe extern "C" fn gl_get_proc_address(
    ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if ctx.is_null() || name.is_null() {
        return ptr::null_mut();
    }
    let bridge = unsafe { &*(ctx as *const ProcAddrBridge) };
    let Ok(name_str) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return ptr::null_mut();
    };
    (bridge.resolver)(name_str) as *mut c_void
}

/// What a core's event thread, its renderer and the app share.
struct CoreState {
    snapshot: RwLock<PlaybackSnapshot>,
    position_bits: AtomicU64,
    seeks: SeekGate,
    /// mpv has a picture to draw, and the number of the file it was on by then.
    frame_dirty: AtomicBool,
    waiting_of: AtomicI64,
    /// The number of the file opened last, of the one mpv is on, and of the last one there has
    /// been a picture of. mpv numbers its files in the same way.
    opened: AtomicI64,
    started: AtomicI64,
    pictured: AtomicI64,
    running: AtomicBool,
}

impl CoreState {
    fn position_secs(&self) -> f64 {
        f64::from_bits(self.position_bits.load(Ordering::Relaxed))
    }

    /// mpv shows a picture of the file with this number.
    fn note_picture(&self, file: &AtomicI64) {
        let file = file.load(Ordering::Acquire);
        self.pictured.fetch_max(file, Ordering::AcqRel);
    }

    /// Whether there has been a picture of the file opened last.
    fn has_picture(&self) -> bool {
        self.pictured.load(Ordering::Acquire) >= self.opened.load(Ordering::Acquire)
    }
}

/// What the cores share.
struct Shared {
    /// The core that plays. The app only hears of that one.
    playing: Mutex<usize>,
    /// Counts the changes of the snapshot, except for the position.
    version: AtomicU64,
    events: Sender<PlaybackEvent>,
    /// Called after events the UI must handle even when it isn't drawing (minimized or hidden):
    /// end of file and errors.
    event_wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
    boost: AtomicBool,
}

/// How a core's event thread tells the app about it.
struct Reports {
    core: usize,
    shared: Arc<Shared>,
}

impl Reports {
    fn changed(&self) {
        self.shared.version.fetch_add(1, Ordering::Release);
    }

    fn send(&self, event: PlaybackEvent) {
        // Locked until it is sent: none may come after another core has taken over.
        let playing = self.shared.playing.lock();
        if *playing == self.core {
            let _ = self.shared.events.try_send(event);
        }
    }

    fn wake(&self) {
        if let Some(wake) = self.shared.event_wake.get() {
            wake();
        }
    }
}

/// A file as it was when it was opened, and where playback starts.
#[derive(Debug, Clone, PartialEq)]
struct OpenFile {
    path: PathBuf,
    start_secs: Option<f64>,
    size: u64,
    modified: Option<SystemTime>,
}

impl OpenFile {
    fn new(path: PathBuf, start_secs: Option<f64>) -> Result<Self, PlaybackError> {
        let Ok(meta) = std::fs::metadata(&path) else {
            return Err(PlaybackError::FileNotFound(path.display().to_string()));
        };
        Ok(Self {
            path,
            start_secs,
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    fn title(&self) -> String {
        match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        }
    }
}

/// One core plays, one has the next file open, and one is free for any other file.
const CORES: usize = 3;

/// What the cores that do not play are there for, by their numbers.
#[derive(Default)]
struct Others {
    /// Those with a file that played before, until the first picture of the one that follows is
    /// on the screen. While a decoder is closed, the graphics driver does nothing else.
    before: Vec<usize>,
    /// The one with a file opened ahead.
    ahead: Option<(usize, OpenFile)>,
    /// The last of them may still be letting go of its file.
    free: VecDeque<usize>,
}

/// One mpv with its event thread and its renderer.
struct Core {
    api: Arc<MpvApi>,
    handle: SendHandle,
    state: Arc<CoreState>,
    render_ctx: Mutex<Option<SendRenderCtx>>,
    callback_box: Mutex<Option<Box<UpdateCallbackState>>>,
    _proc_bridge: Mutex<Option<Box<ProcAddrBridge>>>,
    event_thread: Option<JoinHandle<()>>,
}

impl Core {
    fn new(api: &Arc<MpvApi>, vo: &str, reports: Reports) -> Result<Self, PlaybackError> {
        let api = api.clone();
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err(PlaybackError::BackendUnavailable(
                "mpv_create returned null".into(),
            ));
        }

        // Seek and scrub settings; decoding stays at mpv's spec-compliant defaults.
        let opts = [
            ("vo", vo),
            ("hwdec", "auto-safe"),
            ("vd-lavc-threads", "0"),
            ("keep-open", "yes"),
            // Positions are relative to the container start; vide converts with that origin.
            ("rebase-start-time", "yes"),
            ("hr-seek", "yes"),
            ("hr-seek-framedrop", "yes"),
            ("hr-seek-demuxer-offset", "0"),
            ("demuxer-seekable-cache", "yes"),
            // mpv would read 150 MiB ahead and keep 50 that it has played. The system caches
            // files too, so that takes memory and delays the first picture for nothing.
            ("cache", "yes"),
            ("cache-secs", READ_AHEAD),
            ("demuxer-max-back-bytes", "16MiB"),
            ("demuxer-donate-buffer", "no"),
            // Attached album art should not create a video surface or trigger aspect fitting.
            ("audio-display", "no"),
            ("audio-wait-open", "0"),
            ("sws-fast", "yes"),
            // 32x32 instead of 64x64 dots. Working out the pattern takes 10 ms otherwise, in the
            // first picture's way.
            ("dither-size-fruit", "5"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("ytdl", "no"),
            ("volume", "100"),
            ("volume-max", "200"),
            ("audio-client-name", "vide"),
        ];
        for (k, v) in opts {
            set_opt(&api, handle, k, v);
        }

        if vo == "null" {
            // Headless playback tests must work without a sound device.
            set_opt(&api, handle, "ao", "null");
        }
        let init_rc = unsafe { (api.initialize)(handle) };
        if init_rc < 0 {
            let err = api.err_str(init_rc);
            unsafe { (api.terminate_destroy)(handle) };
            return Err(PlaybackError::BackendUnavailable(format!(
                "mpv_initialize failed: {err}"
            )));
        }

        observe(&api, handle, 1, "time-pos", MPV_FORMAT_DOUBLE);
        observe(&api, handle, 2, "duration", MPV_FORMAT_DOUBLE);
        observe(&api, handle, 3, "pause", MPV_FORMAT_FLAG);
        observe(&api, handle, 4, "eof-reached", MPV_FORMAT_FLAG);
        observe(&api, handle, 5, "paused-for-cache", MPV_FORMAT_FLAG);
        observe(&api, handle, 6, "volume", MPV_FORMAT_DOUBLE);
        observe(&api, handle, 7, "mute", MPV_FORMAT_FLAG);
        observe(&api, handle, 8, "speed", MPV_FORMAT_DOUBLE);
        observe(&api, handle, 9, "dwidth", MPV_FORMAT_INT64);
        observe(&api, handle, 10, "dheight", MPV_FORMAT_INT64);
        observe(&api, handle, 11, "hwdec-current", MPV_FORMAT_STRING);
        observe(&api, handle, 12, "video-codec", MPV_FORMAT_STRING);
        observe(&api, handle, 13, "audio-codec-name", MPV_FORMAT_STRING);
        observe(&api, handle, 14, "track-list/count", MPV_FORMAT_INT64);
        observe(&api, handle, 15, "chapter-list/count", MPV_FORMAT_INT64);
        observe(&api, handle, 16, "aid", MPV_FORMAT_NONE);
        observe(&api, handle, 17, "sid", MPV_FORMAT_NONE);

        let state = Arc::new(CoreState {
            snapshot: RwLock::new(PlaybackSnapshot::default()),
            position_bits: AtomicU64::new(0.0f64.to_bits()),
            seeks: SeekGate::new(),
            frame_dirty: AtomicBool::new(false),
            waiting_of: AtomicI64::new(0),
            opened: AtomicI64::new(0),
            started: AtomicI64::new(0),
            pictured: AtomicI64::new(0),
            running: AtomicBool::new(true),
        });
        let event_thread = std::thread::Builder::new()
            .name("mpv-events".into())
            .spawn({
                let (api, handle, state) = (api.clone(), SendHandle(handle), state.clone());
                move || run_event_loop(api, handle, state, reports)
            })
            .expect("spawn mpv-events thread");

        Ok(Self {
            api,
            handle: SendHandle(handle),
            state,
            render_ctx: Mutex::new(None),
            callback_box: Mutex::new(None),
            _proc_bridge: Mutex::new(None),
            event_thread: Some(event_thread),
        })
    }

    /// Open a file in place of the current one.
    fn load(&self, file: &OpenFile, paused: bool) -> Result<(), PlaybackError> {
        let position = file.start_secs.unwrap_or(0.0);
        {
            let mut snap = self.state.snapshot.write();
            snap.state = PlaybackState::Loading;
            snap.path = Some(file.path.clone());
            snap.title = file.title();
            snap.position_secs = position;
            snap.duration_secs = 0.0;
            snap.video_width = 0;
            snap.video_height = 0;
            snap.video_codec.clear();
            snap.audio_codec.clear();
            snap.active_hwdec.clear();
            snap.tracks.clear();
            snap.chapters.clear();
        }
        self.state
            .position_bits
            .store(position.to_bits(), Ordering::Relaxed);
        self.state.opened.fetch_add(1, Ordering::AcqRel);
        self.state.seeks.reset();

        let _ = self.set_flag("pause", paused);
        let start = match file.start_secs.filter(|secs| *secs > 0.5) {
            Some(secs) => format!("{secs:.3}"),
            None => "none".into(),
        };
        let _ = self.set("start", &start);
        self.run_cmd(&["loadfile", &file.path.to_string_lossy(), "replace"])
    }

    fn failed(&self) -> bool {
        matches!(self.state.snapshot.read().state, PlaybackState::Failed(_))
    }

    fn stop(&self) -> Result<(), PlaybackError> {
        self.run_cmd(&["stop"])?;
        let mut snap = self.state.snapshot.write();
        snap.state = PlaybackState::Empty;
        snap.path = None;
        snap.title.clear();
        Ok(())
    }

    fn init_gl_render(
        &self,
        resolver: Box<dyn Fn(&str) -> *const c_void + Send + Sync>,
        wakeup: Box<dyn Fn() + Send + Sync>,
        native_display: Option<NativeDisplay>,
    ) -> Result<(), PlaybackError> {
        let mut bridge = Box::new(ProcAddrBridge { resolver });
        let bridge_ptr: *mut c_void = (&mut *bridge as *mut ProcAddrBridge).cast();

        let mut gl_init = mpv_opengl_init_params {
            get_proc_address: Some(gl_get_proc_address),
            get_proc_address_ctx: bridge_ptr,
        };
        let api_type = CString::new("opengl").unwrap();

        let mut params = vec![
            mpv_render_param {
                type_: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&mut gl_init as *mut mpv_opengl_init_params).cast(),
            },
        ];
        match native_display {
            Some(NativeDisplay::X11(display)) => params.push(mpv_render_param {
                type_: MPV_RENDER_PARAM_X11_DISPLAY,
                data: display,
            }),
            Some(NativeDisplay::Wayland(display)) => params.push(mpv_render_param {
                type_: MPV_RENDER_PARAM_WL_DISPLAY,
                data: display,
            }),
            None => {}
        }
        params.push(mpv_render_param {
            type_: MPV_RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        });

        let mut raw_ctx: *mut mpv_render_context = ptr::null_mut();
        let rc = unsafe {
            (self.api.render_context_create)(&mut raw_ctx, self.handle.0, params.as_mut_ptr())
        };
        if rc < 0 || raw_ctx.is_null() {
            return Err(PlaybackError::BackendUnavailable(format!(
                "mpv_render_context_create failed: {}",
                self.api.err_str(rc)
            )));
        }

        let mut cb_state = Box::new(UpdateCallbackState {
            core: self.state.clone(),
            wakeup,
        });
        let cb_ptr: *mut c_void = (&mut *cb_state as *mut UpdateCallbackState).cast();

        unsafe {
            (self.api.render_context_set_update_callback)(
                raw_ctx,
                Some(on_mpv_render_update),
                cb_ptr,
            );
        }

        *self._proc_bridge.lock() = Some(bridge);
        *self.callback_box.lock() = Some(cb_state);
        *self.render_ctx.lock() = Some(SendRenderCtx(raw_ctx));
        Ok(())
    }

    /// Whether mpv has a picture to draw, and whether it is one of another frame. mpv also has
    /// the current one drawn again, for example while a long seek runs.
    fn check_update(&self) -> Option<bool> {
        if !self.state.frame_dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        let guard = self.render_ctx.lock();
        let ctx = guard.as_ref()?;
        let flags = unsafe { (self.api.render_context_update)(ctx.0) };
        if flags & MPV_RENDER_UPDATE_FRAME == 0 {
            return None;
        }
        let mut info = mpv_render_frame_info {
            flags: 0,
            target_time: 0,
        };
        let rc = unsafe {
            (self.api.render_context_get_info)(
                ctx.0,
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_NEXT_FRAME_INFO,
                    data: (&raw mut info).cast(),
                },
            )
        };
        let new = rc >= 0
            && info.flags & MPV_RENDER_FRAME_INFO_PRESENT != 0
            && info.flags & (MPV_RENDER_FRAME_INFO_REDRAW | MPV_RENDER_FRAME_INFO_REPEAT) == 0;
        if new {
            self.state.note_picture(&self.state.waiting_of);
        }
        Some(new)
    }

    fn render_to_fbo(&self, fbo: i32, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        let guard = self.render_ctx.lock();
        let Some(ctx) = guard.as_ref() else {
            return;
        };
        let mut fbo_desc = mpv_opengl_fbo {
            fbo,
            w: width,
            h: height,
            internal_format: 0,
        };
        let mut flip_y: c_int = 1;
        let mut block: c_int = 0;

        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&mut fbo_desc as *mut mpv_opengl_fbo).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_FLIP_Y,
                data: (&mut flip_y as *mut c_int).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&mut block as *mut c_int).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];

        unsafe {
            let _ = (self.api.render_context_render)(ctx.0, params.as_mut_ptr());
        }
    }

    /// Take the picture without drawing it.
    fn skip_picture(&self) {
        let guard = self.render_ctx.lock();
        let Some(ctx) = guard.as_ref() else {
            return;
        };
        let mut skip: c_int = 1;
        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_SKIP_RENDERING,
                data: (&raw mut skip).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        unsafe {
            let _ = (self.api.render_context_render)(ctx.0, params.as_mut_ptr());
        }
    }

    fn report_swap(&self) {
        let guard = self.render_ctx.lock();
        if let Some(ctx) = guard.as_ref() {
            unsafe {
                (self.api.render_context_report_swap)(ctx.0);
            }
        }
    }

    fn destroy_gl_render(&self) {
        let mut guard = self.render_ctx.lock();
        if let Some(ctx) = guard.take() {
            unsafe {
                (self.api.render_context_set_update_callback)(ctx.0, None, ptr::null_mut());
                (self.api.render_context_free)(ctx.0);
            }
        }
        *self.callback_box.lock() = None;
    }

    fn run_cmd(&self, args: &[&str]) -> Result<(), PlaybackError> {
        let c_args: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s).map_err(|e| PlaybackError::CommandFailed(e.to_string())))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());

        let rc = unsafe { (self.api.command_async)(self.handle.0, 0, ptrs.as_ptr()) };
        if rc < 0 {
            return Err(PlaybackError::CommandFailed(self.api.err_str(rc)));
        }
        Ok(())
    }

    /// Non-blocking property setter via `mpv_command_async("set", name, val)` so the UI thread
    /// NEVER blocks waiting for mpv's decoder thread during scrubbing or seeking!
    fn set(&self, name: &str, val: &str) -> Result<(), PlaybackError> {
        self.run_cmd(&["set", name, val])
    }

    fn set_flag(&self, name: &str, val: bool) -> Result<(), PlaybackError> {
        self.set(name, if val { "yes" } else { "no" })
    }

    fn quit(&self) {
        self.state.running.store(false, Ordering::SeqCst);
        self.destroy_gl_render();
        let _ = self.run_cmd(&["quit"]);
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.quit();
        if let Some(join) = self.event_thread.take() {
            let _ = join.join();
        }
        unsafe {
            (self.api.terminate_destroy)(self.handle.0);
        }
    }
}

/// High-performance `libmpv` backend implementing `PlaybackBackend` with:
/// - Zero-allocation atomic position reads & dirty-versioned snapshots
/// - Coalesced in-flight seeking with fast-decode scrubbing mode
/// - OpenGL FBO rendering decoupled from UI repaints
/// - The next file opened ahead. From one file to the next mpv takes 120 to 220 ms, 50 to 100 of
///   them to let go of the hardware decoder. So another core has that file ready, and a third
///   one is free for any other file. They take turns.
pub struct MpvBackend {
    api: Arc<MpvApi>,
    vo: String,
    cores: [OnceLock<Core>; CORES],
    shared: Arc<Shared>,
    event_rx: Receiver<PlaybackEvent>,
    files_opened: AtomicU64,
    new_pictures: AtomicU64,
    /// Every setting made so far. They hold for all cores.
    settings: Mutex<Vec<(String, String)>>,
    others: Mutex<Others>,
    api_version_str: String,
}

impl MpvBackend {
    pub fn new(libmpv_path: &Path) -> Result<Arc<Self>, PlaybackError> {
        Self::new_with_vo(libmpv_path, "libmpv")
    }

    pub fn new_with_vo(libmpv_path: &Path, vo: &str) -> Result<Arc<Self>, PlaybackError> {
        let api = Arc::new(MpvApi::load(libmpv_path).map_err(PlaybackError::BackendUnavailable)?);

        let version_raw = unsafe { (api.client_api_version)() };
        let major = (version_raw >> 16) & 0xFFFF;
        let minor = version_raw & 0xFFFF;
        let api_version_str = format!("libmpv API {major}.{minor}");

        // Unbounded: only state changes go through it (positions are an atomic), so it stays
        // small, and an end-of-file or error must never be dropped while the UI isn't reading.
        let (events, event_rx) = unbounded();
        let backend = Self {
            api,
            vo: vo.into(),
            cores: Default::default(),
            shared: Arc::new(Shared {
                playing: Mutex::new(0),
                version: AtomicU64::new(1),
                events,
                event_wake: OnceLock::new(),
                boost: AtomicBool::new(false),
            }),
            event_rx,
            files_opened: AtomicU64::new(0),
            new_pictures: AtomicU64::new(0),
            settings: Default::default(),
            others: Default::default(),
            api_version_str,
        };
        let first = backend.new_core(0)?;
        backend.cores[0].get_or_init(|| first);
        Ok(Arc::new(backend))
    }

    fn new_core(&self, number: usize) -> Result<Core, PlaybackError> {
        let reports = Reports {
            core: number,
            shared: self.shared.clone(),
        };
        let core = Core::new(&self.api, &self.vo, reports)?;
        for (name, value) in &*self.settings.lock() {
            core.set(name, value)?;
        }
        Ok(core)
    }

    /// Number of the core that plays. It changes when a file starts in another one.
    pub fn playing_core(&self) -> usize {
        *self.shared.playing.lock()
    }

    fn core(&self, number: usize) -> &Core {
        self.cores[number].get().expect("a core that was set up")
    }

    fn playing(&self) -> &Core {
        self.core(self.playing_core())
    }

    /// The cores that do not play, with their numbers.
    fn others(&self) -> impl Iterator<Item = (usize, &Core)> {
        let playing = self.playing_core();
        let others = (self.cores.iter().enumerate()).filter(move |(n, _)| *n != playing);
        others.filter_map(|(n, core)| Some((n, core.get()?)))
    }

    /// The one with a file opened ahead.
    fn ahead(&self) -> Option<&Core> {
        let others = self.others.lock();
        others.ahead.as_ref().map(|(number, _)| self.core(*number))
    }

    pub fn api_version(&self) -> &str {
        &self.api_version_str
    }

    /// Zero-allocation atomic position read (avoids locking/cloning snapshot every frame).
    pub fn position_secs_fast(&self) -> f64 {
        self.playing().state.position_secs()
    }

    /// Monotonic version counter bumped only when non-position metadata/state changes.
    pub fn snapshot_version(&self) -> u64 {
        self.shared.version.load(Ordering::Acquire)
    }

    /// True until the last seek has ended, with its picture shown.
    pub fn is_seek_in_flight(&self) -> bool {
        self.playing().state.seeks.busy()
    }

    pub fn seeks(&self) -> Seeks {
        let seeks = &self.playing().state.seeks;
        Seeks {
            done: seeks.done.load(Ordering::Acquire),
            led_to: f64::from_bits(seeks.led_to.load(Ordering::Relaxed)),
            sent: seeks.sent.load(Ordering::Acquire),
        }
    }

    /// Call `wake` after end-of-file and error events, so the app can handle them while it
    /// isn't drawing (minimized or hidden). Only the first call has an effect.
    pub fn set_event_wakeup(&self, wake: Box<dyn Fn() + Send + Sync>) {
        let _ = self.shared.event_wake.set(wake);
    }

    /// While scrubbing, show a picture without first decoding the one after it. No decoder
    /// option may change here: mpv opens the decoder anew for each, which takes 100 ms and
    /// more, and exact seeks skip the frames nothing refers to anyway.
    pub fn set_scrubbing_fast_mode(&self, active: bool) {
        let _ = self.playing().set_flag("video-latency-hacks", active);
    }

    /// Pictures of another frame that `check_update` has announced so far.
    pub fn new_pictures(&self) -> u64 {
        self.new_pictures.load(Ordering::Relaxed)
    }

    /// The open file was renamed on disk (mpv keeps its handle, so playback continues): point
    /// the snapshot at the new name. Without this the next snapshot refresh restores the old
    /// path. No-op if a different file is open by now.
    pub fn note_renamed(&self, old_path: &Path, new_path: &Path, new_title: &str) {
        let mut snap = self.playing().state.snapshot.write();
        if snap.path.as_deref() != Some(old_path) {
            return;
        }
        snap.path = Some(new_path.to_path_buf());
        snap.title = new_title.to_string();
        drop(snap);
        self.changed();
    }

    /// Immediately dispatch any coalesced scrub seek once the previous frame finishes decoding,
    /// eliminating wait latency on the mpv event thread.
    pub fn flush_pending_seek(&self) {
        let core = self.playing();
        core.state.seeks.flush(&core.api, core.handle.0);
    }

    /// Create the OpenGL render context. `native_display` passes the X11 `Display*` or Wayland
    /// `wl_display*` the GL context lives on, which mpv needs for zero-copy VA-API interop on
    /// Linux; without it hardware decoding falls back to copying frames through system memory.
    pub fn init_gl_render<F, W>(
        &self,
        get_proc_addr: F,
        wakeup_ui: W,
        native_display: Option<NativeDisplay>,
    ) -> Result<(), PlaybackError>
    where
        F: Fn(&str) -> *const c_void + Send + Sync + 'static,
        W: Fn() + Send + Sync + 'static,
    {
        self.playing()
            .init_gl_render(Box::new(get_proc_addr), Box::new(wakeup_ui), native_display)
    }

    /// Returns true ONLY when mpv has decoded a new video frame that needs rendering into our FBO.
    pub fn check_update(&self) -> bool {
        let core = self.playing();
        let update = core.check_update();
        if update == Some(true) {
            self.new_pictures.fetch_add(1, Ordering::Relaxed);
        }
        update.is_some()
    }

    /// Files opened so far.
    pub fn files_opened(&self) -> u64 {
        self.files_opened.load(Ordering::Relaxed)
    }

    /// Whether there has been a picture of the file opened last. Until then the one before may
    /// still be drawn.
    pub fn has_picture(&self) -> bool {
        self.playing().state.has_picture()
    }

    /// Render the current video frame into the given OpenGL FBO. Once it is on the screen,
    /// `report_swap` has to follow, even if it was only drawn anew.
    pub fn render_to_fbo(&self, fbo: i32, width: i32, height: i32) {
        // One that came since the caller asked is taken now and never announced again.
        self.check_update();
        self.playing().render_to_fbo(fbo, width, height);
    }

    /// Take the picture `check_update` has announced without drawing it. mpv waits for that.
    pub fn skip_picture(&self) {
        let core = self.playing();
        core.skip_picture();
        core.report_swap();
    }

    /// What `render_to_fbo` drew is on the screen. mpv stands still for up to 200 ms if it does
    /// not hear of that.
    pub fn report_swap(&self) {
        self.playing().report_swap();
    }

    pub fn destroy_gl_render(&self) {
        for core in self.cores.iter().filter_map(OnceLock::get) {
            core.destroy_gl_render();
        }
    }

    /// Whether there are as many cores as are of use.
    pub fn has_all_cores(&self) -> bool {
        self.cores.iter().all(|core| core.get().is_some())
    }

    /// Whether there is a core to open a file ahead in.
    pub fn can_prepare(&self) -> bool {
        self.others().next().is_some()
    }

    /// Set up another core without a renderer.
    pub fn add_core(&self) -> Result<(), PlaybackError> {
        self.add(|_| Ok(()))
    }

    /// Set up another core with its renderer. Takes about 10 ms. The parameters are those of
    /// `init_gl_render`.
    pub fn add_core_with_gl_render<F, W>(
        &self,
        get_proc_addr: F,
        wakeup_ui: W,
        native_display: Option<NativeDisplay>,
    ) -> Result<(), PlaybackError>
    where
        F: Fn(&str) -> *const c_void + Send + Sync + 'static,
        W: Fn() + Send + Sync + 'static,
    {
        self.add(|core| {
            core.init_gl_render(Box::new(get_proc_addr), Box::new(wakeup_ui), native_display)
        })
    }

    fn add(
        &self,
        set_up: impl FnOnce(&Core) -> Result<(), PlaybackError>,
    ) -> Result<(), PlaybackError> {
        // These sound systems may let only one player at a time at the device. A file opened
        // ahead would then stay silent.
        let sound = get_prop_string(&self.api, self.playing().handle.0, "current-ao");
        if let Some(sound @ ("alsa" | "oss")) = sound.as_deref() {
            return Err(PlaybackError::BackendUnavailable(format!(
                "{sound} may not play two files"
            )));
        }
        if let Some(number) = self.cores.iter().position(|core| core.get().is_none()) {
            let core = self.new_core(number)?;
            set_up(&core)?;
            self.cores[number].get_or_init(|| core);
            self.others.lock().free.push_back(number);
        }
        Ok(())
    }

    /// Open a file ahead, up to its first picture. `Open` then only has to let it go on.
    pub fn prepare(&self, path: &Path, start_secs: Option<f64>) -> Result<(), PlaybackError> {
        let file = OpenFile::new(path.to_path_buf(), start_secs)?;
        let mut others = self.others.lock();
        let number = match others.ahead.take() {
            Some((number, open)) if open == file => {
                others.ahead = Some((number, open));
                return Ok(());
            }
            Some((number, _)) => Some(number),
            None => others.free.pop_front().or_else(|| others.before.pop()),
        };
        if let Some(number) = number {
            let core = self.core(number);
            core.set("cache-secs", READ_AHEAD_WAITING)?;
            core.load(&file, true)?;
            others.ahead = Some((number, file));
        }
        Ok(())
    }

    /// Whether a file is open ahead.
    pub fn has_prepared(&self) -> bool {
        self.others.lock().ahead.is_some()
    }

    /// Whether the file that is open ahead has come as far as it can.
    pub fn is_prepared(&self) -> bool {
        self.ahead()
            .is_some_and(|core| core.state.has_picture() || core.failed())
    }

    /// Let go of the file that played before. To be called once the open one is on the screen.
    pub fn close_last(&self) {
        let mut others = self.others.lock();
        for number in std::mem::take(&mut others.before) {
            let _ = self.core(number).stop();
            others.free.push_back(number);
        }
    }

    /// Let go of all files except the one that plays.
    pub fn unprepare(&self) {
        {
            let mut others = self.others.lock();
            let ahead = others.ahead.take();
            others.before.extend(ahead.map(|(number, _)| number));
        }
        self.close_last();
    }

    /// Whether there is a picture of the file opened ahead to draw, for the first time or anew.
    /// Has to be called whenever a core that does not play may have a picture: it stands still
    /// for 200 ms if nobody takes it.
    pub fn check_prepared(&self) -> bool {
        let others = self.others.lock();
        let ahead = others.ahead.as_ref().map(|(number, _)| *number);
        let mut wanted = false;
        for (number, core) in self.others() {
            if core.check_update().is_none() {
                continue;
            }
            if ahead == Some(number) && core.state.has_picture() {
                wanted = true;
            } else {
                core.skip_picture();
                core.report_swap();
            }
        }
        wanted
    }

    pub fn render_prepared(&self, fbo: i32, width: i32, height: i32) {
        if let Some(core) = self.ahead() {
            core.render_to_fbo(fbo, width, height);
            core.report_swap();
        }
    }

    fn open(&self, file: OpenFile, paused: bool) -> Result<(), PlaybackError> {
        let core = self.playing();
        // Another file may come in the middle of a drag.
        let _ = core.set_flag("video-latency-hacks", false);
        let mut others = self.others.lock();
        let ahead = others.ahead.take_if(|(_, open)| *open == file);
        let ready = ahead.map(|(number, _)| number);
        if let Some(number) = ready.or_else(|| others.free.pop_front()) {
            let next = self.core(number);
            core.set_flag("pause", true)?;
            next.set("cache-secs", READ_AHEAD)?;
            if ready.is_some() && !next.failed() {
                next.set_flag("pause", paused)?;
            } else {
                next.load(&file, paused)?;
            }
            others.before.push(self.playing_core());
            self.take_over(core, number, paused);
        } else {
            // They all have a file open, and to let go of any takes the same time.
            core.load(&file, paused)?;
        }
        self.files_opened.fetch_add(1, Ordering::Relaxed);
        self.changed();
        let title = file.title();
        let _ = self.shared.events.try_send(PlaybackEvent::Opened {
            path: file.path,
            title,
        });
        Ok(())
    }

    /// This core plays from now on, with the same settings.
    fn take_over(&self, old: &Core, number: usize, paused: bool) {
        {
            let old = old.state.snapshot.read();
            let mut new = self.core(number).state.snapshot.write();
            new.volume = old.volume;
            new.muted = old.muted;
            new.rate = old.rate;
            new.loop_file = old.loop_file;
            new.hwdec_enabled = old.hwdec_enabled;
            new.subtitle_delay = old.subtitle_delay;
            new.audio_delay = old.audio_delay;
            new.fit_mode = old.fit_mode;
            if new.state == PlaybackState::ReadyPaused && !paused {
                new.state = PlaybackState::Playing;
            }
        }
        *self.shared.playing.lock() = number;
    }

    fn changed(&self) {
        self.shared.version.fetch_add(1, Ordering::Release);
    }

    fn setting(&self, name: &str) -> Option<String> {
        let settings = self.settings.lock();
        let found = settings.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.clone())
    }

    /// Change a setting, which then holds for later files as well, in all cores.
    fn set_prop_str(&self, name: &str, val: &str) -> Result<(), PlaybackError> {
        {
            let mut settings = self.settings.lock();
            settings.retain(|(n, _)| n != name);
            settings.push((name.into(), val.into()));
        }
        for (_, core) in self.others() {
            core.set(name, val)?;
        }
        self.playing().set(name, val)
    }

    fn set_prop_f64(&self, name: &str, val: f64) -> Result<(), PlaybackError> {
        self.set_prop_str(name, &format!("{val:.6}"))
    }

    fn set_prop_flag(&self, name: &str, val: bool) -> Result<(), PlaybackError> {
        self.set_prop_str(name, if val { "yes" } else { "no" })
    }
}

impl PlaybackBackend for MpvBackend {
    fn send(&self, cmd: PlaybackCommand) -> Result<(), PlaybackError> {
        match cmd {
            PlaybackCommand::Open {
                path,
                start_paused,
                start_secs,
            } => self.open(OpenFile::new(path, start_secs)?, start_paused)?,
            PlaybackCommand::Play => {
                let core = self.playing();
                let is_ended = core.state.snapshot.read().state == PlaybackState::Ended;
                if is_ended {
                    let _ = core.run_cmd(&["seek", "0", "absolute+exact"]);
                }
                core.set_flag("pause", false)?;
            }
            PlaybackCommand::Pause => {
                self.playing().set_flag("pause", true)?;
            }
            PlaybackCommand::TogglePause => {
                let core = self.playing();
                let state = core.state.snapshot.read().state.clone();
                if state == PlaybackState::Ended {
                    let _ = core.run_cmd(&["seek", "0", "absolute+exact"]);
                    core.set_flag("pause", false)?;
                } else {
                    let playing = state == PlaybackState::Playing;
                    core.set_flag("pause", playing)?;
                }
            }
            PlaybackCommand::Stop => {
                self.playing().stop()?;
                self.changed();
            }
            PlaybackCommand::Seek { target_secs, mode } => {
                let core = self.playing();
                core.state
                    .seeks
                    .submit(&core.api, core.handle.0, target_secs.max(0.0), mode)?;
            }
            PlaybackCommand::SeekRelative { delta_secs, mode } => {
                let flags = match mode {
                    SeekMode::Keyframe => "relative+keyframes",
                    SeekMode::Accurate => "relative+exact",
                };
                let core = self.playing();
                *core.state.seeks.pending.lock() = None;
                let number = core.state.seeks.mark_sent(mode);
                dispatch_seek(&core.api, core.handle.0, number, delta_secs, flags)?;
            }
            PlaybackCommand::StepFrame(dir) => match dir {
                StepDirection::Forward => self.playing().run_cmd(&["frame-step"])?,
                StepDirection::Backward => self.playing().run_cmd(&["frame-back-step"])?,
            },
            PlaybackCommand::SetVolume(v) => {
                let clamped = v.clamp(0.0, 200.0);
                if self.shared.boost.load(Ordering::Acquire) {
                    // mpv's own volume is downstream of af. Put excess gain *before*
                    // the limiter so the output cannot clip at high settings.
                    let gain = (clamped / 100.).max(1.);
                    let prev = self.playing().state.snapshot.read().volume;
                    if clamped > 100. || prev > 100. {
                        self.set_prop_str(
                            "af",
                            &format!("lavfi=[volume={gain:.3},alimiter=limit=0.95:level=false]"),
                        )?;
                    }
                    self.set_prop_f64("volume", clamped.min(100.))?;
                } else {
                    self.set_prop_f64("volume", clamped)?
                }
                self.playing().state.snapshot.write().volume = clamped;
                self.changed();
            }
            PlaybackCommand::SetMute(m) => {
                self.set_prop_flag("mute", m)?;
                self.playing().state.snapshot.write().muted = m;
                self.changed();
            }
            PlaybackCommand::SetRate(r) => {
                let clamped = r.clamp(0.1, 8.0);
                self.set_prop_f64("speed", clamped)?;
                self.playing().state.snapshot.write().rate = clamped;
                self.changed();
            }
            PlaybackCommand::SelectAudioTrack(id) => {
                // The next file mpv opens gets the same track.
                self.unprepare();
                match id {
                    Some(i) => self.set_prop_str("aid", &i.to_string())?,
                    None => self.set_prop_str("aid", "no")?,
                }
                // `set_prop_str` is async; optimistically update `selected` now instead of
                // reading a stale `track-list`. The `aid` property observer reconciles with
                // mpv once the core thread applies the switch.
                {
                    let mut snap = self.playing().state.snapshot.write();
                    for t in &mut snap.tracks {
                        if t.kind == TrackKind::Audio {
                            t.selected = id == Some(t.id);
                        }
                    }
                }
                self.changed();
            }
            PlaybackCommand::SelectSubtitleTrack(id) => {
                self.unprepare();
                match id {
                    Some(i) => self.set_prop_str("sid", &i.to_string())?,
                    None => self.set_prop_str("sid", "no")?,
                }
                {
                    let mut snap = self.playing().state.snapshot.write();
                    for t in &mut snap.tracks {
                        if t.kind == TrackKind::Subtitle {
                            t.selected = id == Some(t.id);
                        }
                    }
                }
                self.changed();
            }
            PlaybackCommand::AddExternalSubtitle(path) => {
                let p = path.to_string_lossy();
                self.playing().run_cmd(&["sub-add", &p, "select"])?;
            }
            PlaybackCommand::SetSubtitleDelay(secs) => {
                self.set_prop_f64("sub-delay", secs)?;
                self.playing().state.snapshot.write().subtitle_delay = secs;
                self.changed();
            }
            PlaybackCommand::SetAudioDelay(secs) => {
                self.set_prop_f64("audio-delay", secs)?;
                self.playing().state.snapshot.write().audio_delay = secs;
                self.changed();
            }
            PlaybackCommand::SetRepeat(range) => {
                self.set_prop_str("ab-loop-b", "no")?;
                if let Some((a, b)) = range {
                    self.set_prop_f64("ab-loop-a", a)?;
                    self.set_prop_f64("ab-loop-b", b)?;
                } else {
                    self.set_prop_str("ab-loop-a", "no")?;
                }
            }
            PlaybackCommand::SetRotation(rotation) => {
                // It only holds for this file.
                self.playing().set("video-rotate", &rotation.to_string())?;
            }
            PlaybackCommand::SetSubtitles {
                languages,
                size,
                position,
                outline,
                background,
            } => {
                if self.setting("slang").as_ref() != Some(&languages) {
                    self.unprepare();
                }
                self.set_prop_str("slang", &languages)?;
                self.set_prop_f64("sub-font-size", size as f64)?;
                self.set_prop_str("sub-pos", &position.to_string())?;
                self.set_prop_f64("sub-border-size", outline as f64)?;
                self.set_prop_str(
                    "sub-back-color",
                    if background { "#A0000000" } else { "#00000000" },
                )?;
            }
            PlaybackCommand::SetBoost(on) => {
                self.shared.boost.store(on, Ordering::Release);
                let volume = self.playing().state.snapshot.read().volume;
                if !on {
                    self.set_prop_str("af", "")?
                }
                self.send(PlaybackCommand::SetVolume(if on {
                    volume
                } else {
                    volume.min(150.)
                }))?;
            }
            PlaybackCommand::SetVideoFitMode(mode) => {
                match mode {
                    VideoFitMode::Fit => {
                        let _ = self.set_prop_f64("panscan", 0.0);
                        let _ = self.set_prop_str("video-unscaled", "no");
                    }
                    VideoFitMode::Fill => {
                        let _ = self.set_prop_str("video-unscaled", "no");
                        let _ = self.set_prop_f64("panscan", 1.0);
                    }
                    VideoFitMode::Original => {
                        let _ = self.set_prop_f64("panscan", 0.0);
                        let _ = self.set_prop_str("video-unscaled", "yes");
                    }
                }
                self.playing().state.snapshot.write().fit_mode = mode;
                self.changed();
            }
            PlaybackCommand::SetLoopFile(loop_on) => {
                self.set_prop_str("loop-file", if loop_on { "inf" } else { "no" })?;
                self.playing().state.snapshot.write().loop_file = loop_on;
                self.changed();
            }
            PlaybackCommand::SetHardwareDecode(enable) => {
                self.unprepare();
                self.set_prop_str("hwdec", if enable { "auto-safe" } else { "no" })?;
                self.playing().state.snapshot.write().hwdec_enabled = enable;
                self.changed();
            }
        }
        Ok(())
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        let core = self.playing();
        let mut s = core.state.snapshot.read().clone();
        s.position_secs = core.state.position_secs();
        s
    }

    fn subscribe(&self) -> Receiver<PlaybackEvent> {
        self.event_rx.clone()
    }
}

impl Drop for MpvBackend {
    fn drop(&mut self) {
        // Closing takes a while. Let them all do it at once.
        for core in self.cores.iter().filter_map(OnceLock::get) {
            core.quit();
        }
    }
}

pub(crate) fn set_opt(api: &MpvApi, handle: *mut mpv_handle, k: &str, v: &str) {
    let ck = CString::new(k).unwrap();
    let cv = CString::new(v).unwrap();
    unsafe {
        let _ = (api.set_option_string)(handle, ck.as_ptr(), cv.as_ptr());
    }
}

fn refresh_displayed_video(
    api: &MpvApi,
    handle: *mut mpv_handle,
    state: &CoreState,
    reports: &Reports,
) {
    let width = get_prop_string(api, handle, "dwidth").and_then(|s| s.parse::<u32>().ok());
    let height = get_prop_string(api, handle, "dheight").and_then(|s| s.parse::<u32>().ok());
    let codec = get_prop_string(api, handle, "video-codec").unwrap_or_default();
    let audio = get_prop_string(api, handle, "audio-codec-name").unwrap_or_default();
    let hwdec = get_prop_string(api, handle, "hwdec-current").unwrap_or_default();
    tracing::debug!(?width, ?height, %codec, %hwdec, "displayed video changed");

    let mut snap = state.snapshot.write();
    if let Some(w) = width.filter(|w| *w > 0) {
        snap.video_width = w;
    }
    if let Some(h) = height.filter(|h| *h > 0) {
        snap.video_height = h;
    }
    if !codec.is_empty() {
        snap.video_codec = codec;
    }
    if !audio.is_empty() {
        snap.audio_codec = audio;
    }
    if !hwdec.is_empty() {
        snap.active_hwdec = hwdec;
    }
    let (w, h) = (snap.video_width, snap.video_height);
    let ev = PlaybackEvent::ActiveDecoder {
        hwdec: snap.active_hwdec.clone(),
        video_codec: snap.video_codec.clone(),
        audio_codec: snap.audio_codec.clone(),
    };
    drop(snap);
    reports.changed();
    if w > 0 && h > 0 {
        reports.send(PlaybackEvent::VideoDimensions {
            width: w,
            height: h,
        });
    }
    reports.send(ev);
}

fn observe(api: &MpvApi, handle: *mut mpv_handle, id: u64, name: &str, fmt: c_int) {
    let cn = CString::new(name).unwrap();
    unsafe {
        let _ = (api.observe_property)(handle, id, cn.as_ptr(), fmt);
    }
}

pub(crate) fn get_prop_string(api: &MpvApi, handle: *mut mpv_handle, name: &str) -> Option<String> {
    let cn = CString::new(name).unwrap();
    unsafe {
        let p = (api.get_property_string)(handle, cn.as_ptr());
        if p.is_null() {
            return None;
        }
        let s = CStr::from_ptr(p).to_string_lossy().into_owned();
        (api.free)(p.cast());
        Some(s)
    }
}

fn dispatch_seek(
    api: &MpvApi,
    handle: *mut mpv_handle,
    number: u64,
    secs: f64,
    flags: &str,
) -> Result<(), PlaybackError> {
    let args = ["seek", &format!("{secs:.6}"), flags].map(|a| CString::new(a).unwrap());
    let ptrs = [
        args[0].as_ptr(),
        args[1].as_ptr(),
        args[2].as_ptr(),
        ptr::null(),
    ];
    let rc = unsafe { (api.command_async)(handle, number, ptrs.as_ptr()) };
    if rc < 0 {
        return Err(PlaybackError::CommandFailed(api.err_str(rc)));
    }
    Ok(())
}

fn run_event_loop(api: Arc<MpvApi>, handle: SendHandle, state: Arc<CoreState>, reports: Reports) {
    let CoreState {
        snapshot,
        position_bits,
        seeks,
        running,
        ..
    } = &*state;

    // Numbers of the last seek mpv has accepted, and of the one it is on.
    let (mut accepted, mut started) = (0, 0);

    while running.load(Ordering::Relaxed) {
        // Sleep until mpv has an event. With a seek pending, wake every 5 ms so it goes out as
        // soon as the previous one turns stale (`SeekGate::submit` interrupts the long wait).
        let timeout = if seeks.has_pending() { 0.005 } else { -1.0 };
        let ev_ptr = unsafe { (api.wait_event)(handle.0, timeout) };
        if ev_ptr.is_null() {
            continue;
        }
        let ev = unsafe { &*ev_ptr };
        match ev.event_id {
            MPV_EVENT_NONE => {
                seeks.flush(&api, handle.0);
                continue;
            }
            MPV_EVENT_SHUTDOWN => break,
            MPV_EVENT_START_FILE => {
                let number = if ev.data.is_null() {
                    state.opened.load(Ordering::Acquire)
                } else {
                    unsafe { &*(ev.data as *const mpv_event_start_file) }.playlist_entry_id
                };
                state.started.store(number, Ordering::Release);
                snapshot.write().state = PlaybackState::Loading;
                reports.changed();
                reports.send(PlaybackEvent::StateChanged(PlaybackState::Loading));
            }
            MPV_EVENT_FILE_LOADED => {
                refresh_tracks(&api, handle.0, &state, &reports);
                refresh_chapters(&api, handle.0, &state, &reports);
                refresh_displayed_video(&api, handle.0, &state, &reports);
                let paused = get_prop_string(&api, handle.0, "pause")
                    .as_deref()
                    .is_some_and(|s| s == "yes");
                let st = if paused {
                    PlaybackState::ReadyPaused
                } else {
                    PlaybackState::Playing
                };
                snapshot.write().state = st.clone();
                reports.changed();
                reports.send(PlaybackEvent::StateChanged(st));
            }
            MPV_EVENT_COMMAND_REPLY if ev.reply_userdata != 0 => {
                accepted = accepted.max(ev.reply_userdata);
                if ev.error < 0 {
                    seeks.done.fetch_max(ev.reply_userdata, Ordering::Release);
                }
            }
            MPV_EVENT_SEEK => {
                started = accepted;
                snapshot.write().state = PlaybackState::Seeking;
                reports.changed();
            }
            MPV_EVENT_PLAYBACK_RESTART => {
                // During the seek mpv reported its target. This is the position of the picture.
                let mut at = 0f64;
                let rc = unsafe {
                    let to = (&raw mut at).cast();
                    (api.get_property)(handle.0, c"time-pos".as_ptr(), MPV_FORMAT_DOUBLE, to)
                };
                if rc >= 0 && at.is_finite() {
                    position_bits.store(at.to_bits(), Ordering::Relaxed);
                }
                let at = f64::from_bits(position_bits.load(Ordering::Relaxed));
                seeks.completed(&api, handle.0, started, at);
                refresh_displayed_video(&api, handle.0, &state, &reports);
                // Nobody may have taken it, for example with the window hidden.
                state.note_picture(&state.started);
                let paused = get_prop_string(&api, handle.0, "pause")
                    .as_deref()
                    .is_some_and(|s| s == "yes");
                let st = if paused {
                    PlaybackState::ReadyPaused
                } else {
                    PlaybackState::Playing
                };
                snapshot.write().state = st.clone();
                reports.changed();
                reports.send(PlaybackEvent::StateChanged(st));
            }
            MPV_EVENT_END_FILE => {
                if !ev.data.is_null() {
                    let ef = unsafe { &*(ev.data as *const mpv_event_end_file) };
                    if ef.reason == MPV_END_FILE_REASON_ERROR {
                        let msg = api.err_str(ef.error);
                        snapshot.write().state = PlaybackState::Failed(msg.clone());
                        reports.changed();
                        reports.send(PlaybackEvent::Error(msg));
                        reports.wake();
                    } else if ef.reason == MPV_END_FILE_REASON_EOF {
                        snapshot.write().state = PlaybackState::Ended;
                        reports.changed();
                        reports.send(PlaybackEvent::EndOfStream);
                        reports.wake();
                    }
                }
            }
            MPV_EVENT_VIDEO_RECONFIG => {
                refresh_displayed_video(&api, handle.0, &state, &reports);
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if ev.data.is_null() {
                    continue;
                }
                // `aid` / `sid` are observed with MPV_FORMAT_NONE (null data pointer), so
                // handle track/chapter refresh notifications before the data-pointer check.
                match ev.reply_userdata {
                    14 | 16 | 17 => {
                        refresh_tracks(&api, handle.0, &state, &reports);
                        reports.wake();
                        continue;
                    }
                    15 => {
                        refresh_chapters(&api, handle.0, &state, &reports);
                        reports.wake();
                        continue;
                    }
                    _ => {}
                }
                let prop = unsafe { &*(ev.data as *const mpv_event_property) };
                if prop.data.is_null() {
                    continue;
                }
                match ev.reply_userdata {
                    1 if prop.format == MPV_FORMAT_DOUBLE => {
                        let pos = unsafe { *(prop.data as *const f64) };
                        if pos.is_finite() {
                            // Readers poll this atomic; no event per frame.
                            position_bits.store(pos.to_bits(), Ordering::Relaxed);
                        }
                    }
                    2 if prop.format == MPV_FORMAT_DOUBLE => {
                        let dur = unsafe { *(prop.data as *const f64) };
                        if dur.is_finite() && dur >= 0.0 {
                            snapshot.write().duration_secs = dur;
                            reports.changed();
                            reports.send(PlaybackEvent::Duration(dur));
                        }
                    }
                    3 if prop.format == MPV_FORMAT_FLAG => {
                        let paused = unsafe { *(prop.data as *const c_int) } != 0;
                        let mut snap = snapshot.write();
                        if !matches!(snap.state, PlaybackState::Empty | PlaybackState::Ended) {
                            let st = if paused {
                                PlaybackState::ReadyPaused
                            } else {
                                PlaybackState::Playing
                            };
                            snap.state = st.clone();
                            drop(snap);
                            reports.changed();
                            reports.send(PlaybackEvent::StateChanged(st));
                        }
                    }
                    4 if prop.format == MPV_FORMAT_FLAG => {
                        let eof = unsafe { *(prop.data as *const c_int) } != 0;
                        if eof {
                            snapshot.write().state = PlaybackState::Ended;
                            reports.changed();
                            reports.send(PlaybackEvent::EndOfStream);
                            reports.wake();
                        }
                    }
                    5 if prop.format == MPV_FORMAT_FLAG => {
                        let buf = unsafe { *(prop.data as *const c_int) } != 0;
                        reports.send(PlaybackEvent::Buffering(buf));
                    }
                    6 if prop.format == MPV_FORMAT_DOUBLE => {
                        let vol = unsafe { *(prop.data as *const f64) };
                        if vol.is_finite() && !reports.shared.boost.load(Ordering::Acquire) {
                            snapshot.write().volume = vol;
                            reports.changed();
                        }
                    }
                    7 if prop.format == MPV_FORMAT_FLAG => {
                        let muted = unsafe { *(prop.data as *const c_int) } != 0;
                        snapshot.write().muted = muted;
                        reports.changed();
                    }
                    8 if prop.format == MPV_FORMAT_DOUBLE => {
                        let spd = unsafe { *(prop.data as *const f64) };
                        if spd.is_finite() {
                            snapshot.write().rate = spd;
                            reports.changed();
                        }
                    }
                    9 if prop.format == MPV_FORMAT_INT64 => {
                        let w = unsafe { *(prop.data as *const i64) }.max(0) as u32;
                        let mut snap = snapshot.write();
                        snap.video_width = w;
                        let h = snap.video_height;
                        drop(snap);
                        reports.changed();
                        if w > 0 && h > 0 {
                            reports.send(PlaybackEvent::VideoDimensions {
                                width: w,
                                height: h,
                            });
                        }
                    }
                    10 if prop.format == MPV_FORMAT_INT64 => {
                        let h = unsafe { *(prop.data as *const i64) }.max(0) as u32;
                        let mut snap = snapshot.write();
                        snap.video_height = h;
                        let w = snap.video_width;
                        drop(snap);
                        reports.changed();
                        if w > 0 && h > 0 {
                            reports.send(PlaybackEvent::VideoDimensions {
                                width: w,
                                height: h,
                            });
                        }
                    }
                    11..=13 if prop.format == MPV_FORMAT_STRING => {
                        let ptr = unsafe { *(prop.data as *const *const c_char) };
                        let s = if ptr.is_null() {
                            String::new()
                        } else {
                            unsafe { CStr::from_ptr(ptr) }
                                .to_string_lossy()
                                .into_owned()
                        };
                        let mut snap = snapshot.write();
                        match ev.reply_userdata {
                            11 => snap.active_hwdec = s,
                            12 => snap.video_codec = s,
                            13 => snap.audio_codec = s,
                            _ => {}
                        }
                        let ev_dec = PlaybackEvent::ActiveDecoder {
                            hwdec: snap.active_hwdec.clone(),
                            video_codec: snap.video_codec.clone(),
                            audio_codec: snap.audio_codec.clone(),
                        };
                        drop(snap);
                        reports.changed();
                        reports.send(ev_dec);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
struct MpvRawTrack {
    #[serde(rename = "ff-index")]
    ff_index: Option<usize>,
    #[serde(rename = "src-id")]
    demux_id: Option<i64>,
    #[serde(default)]
    external: bool,
    id: i64,
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    lang: Option<String>,
    codec: Option<String>,
    #[serde(default)]
    selected: bool,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    forced: bool,
}

#[derive(Deserialize)]
struct MpvRawChapter {
    title: Option<String>,
    time: f64,
}

fn refresh_tracks(api: &MpvApi, handle: *mut mpv_handle, state: &CoreState, reports: &Reports) {
    // Some libmpv versions expose a human-readable list instead of JSON.
    let count = get_prop_string(api, handle, "track-list/count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let raw = get_prop_string(api, handle, "track-list")
        .and_then(|s| serde_json::from_str::<Vec<MpvRawTrack>>(&s).ok())
        .unwrap_or_else(|| {
            (0..count)
                .filter_map(|i| {
                    let get =
                        |key: &str| get_prop_string(api, handle, &format!("track-list/{i}/{key}"));
                    let flag = |key| get(key).as_deref() == Some("yes");
                    Some(MpvRawTrack {
                        ff_index: get("ff-index").and_then(|n| n.parse().ok()),
                        demux_id: get("src-id").and_then(|n| n.parse().ok()),
                        external: flag("external"),
                        id: get("id")?.parse().ok()?,
                        kind: get("type")?,
                        title: get("title"),
                        lang: get("lang"),
                        codec: get("codec"),
                        selected: flag("selected"),
                        default: flag("default"),
                        forced: flag("forced"),
                    })
                })
                .collect()
        });
    let tracks: Vec<TrackInfo> = raw
        .into_iter()
        .filter_map(|t| {
            let kind = match t.kind.as_str() {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            Some(TrackInfo {
                ff_index: t.ff_index,
                demux_id: t.demux_id,
                external: t.external,
                id: t.id,
                kind,
                title: t.title,
                lang: t.lang,
                codec: t.codec,
                selected: t.selected,
                is_default: t.default,
                is_forced: t.forced,
            })
        })
        .collect();
    state.snapshot.write().tracks = tracks.clone();
    reports.changed();
    reports.send(PlaybackEvent::TracksChanged(tracks));
}

fn refresh_chapters(api: &MpvApi, handle: *mut mpv_handle, state: &CoreState, reports: &Reports) {
    let count = get_prop_string(api, handle, "chapter-list/count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let raw = get_prop_string(api, handle, "chapter-list")
        .and_then(|s| serde_json::from_str::<Vec<MpvRawChapter>>(&s).ok())
        .unwrap_or_else(|| {
            (0..count)
                .filter_map(|i| {
                    let title = get_prop_string(api, handle, &format!("chapter-list/{i}/title"));
                    let time = get_prop_string(api, handle, &format!("chapter-list/{i}/time"))?
                        .parse()
                        .ok()?;
                    Some(MpvRawChapter { title, time })
                })
                .collect()
        });
    let chapters: Vec<ChapterInfo> = raw
        .into_iter()
        .enumerate()
        .map(|(i, c)| ChapterInfo {
            title: c.title.unwrap_or_else(|| format!("Chapter {}", i + 1)),
            start_secs: c.time,
        })
        .collect();
    state.snapshot.write().chapters = chapters.clone();
    reports.changed();
    reports.send(PlaybackEvent::ChaptersChanged(chapters));
}
