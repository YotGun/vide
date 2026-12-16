use crate::ffi::{
    MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED,
    MPV_EVENT_NONE, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SEEK,
    MPV_EVENT_SHUTDOWN, MPV_EVENT_START_FILE, MPV_EVENT_VIDEO_RECONFIG, MPV_FORMAT_DOUBLE,
    MPV_FORMAT_FLAG, MPV_FORMAT_INT64, MPV_FORMAT_NONE, MPV_FORMAT_STRING,
    MPV_RENDER_PARAM_API_TYPE, MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, MPV_RENDER_PARAM_FLIP_Y,
    MPV_RENDER_PARAM_INVALID, MPV_RENDER_PARAM_OPENGL_FBO, MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
    MPV_RENDER_PARAM_WL_DISPLAY, MPV_RENDER_PARAM_X11_DISPLAY, MPV_RENDER_UPDATE_FRAME, MpvApi,
    mpv_event_end_file, mpv_event_property, mpv_handle, mpv_opengl_fbo, mpv_opengl_init_params,
    mpv_render_context, mpv_render_param,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use media_core::{
    ChapterInfo, PlaybackBackend, PlaybackCommand, PlaybackError, PlaybackEvent, PlaybackSnapshot,
    PlaybackState, SeekMode, StepDirection, TrackInfo, TrackKind, VideoFitMode,
};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
    frame_dirty: Arc<AtomicBool>,
    seeks: Arc<SeekGate>,
    wakeup: Box<dyn Fn() + Send + Sync>,
}

/// The one place that decides when a seek reaches mpv.
///
/// While a seek is decoding, newer targets replace each other in `pending`. The latest one goes
/// out as soon as mpv reports the previous seek done (a new frame from the render callback, or
/// `PLAYBACK_RESTART`), or once the previous seek is older than `stale_after`, so a seek mpv
/// never reports can't stall scrubbing.
struct SeekGate {
    in_flight: AtomicBool,
    pending: Mutex<Option<(f64, SeekMode)>>,
    last_sent: Mutex<(Instant, SeekMode)>,
}

impl SeekGate {
    fn new() -> Self {
        Self {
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

    fn mark_sent(&self, mode: SeekMode) {
        self.in_flight.store(true, Ordering::Release);
        *self.last_sent.lock() = (Instant::now(), mode);
    }

    fn send(
        &self,
        api: &MpvApi,
        handle: *mut mpv_handle,
        target: f64,
        mode: SeekMode,
    ) -> Result<(), PlaybackError> {
        self.mark_sent(mode);
        dispatch_seek(api, handle, target, mode)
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

    /// mpv finished the previous seek.
    fn completed(&self, api: &MpvApi, handle: *mut mpv_handle) {
        self.in_flight.store(false, Ordering::Release);
        self.flush(api, handle);
    }

    fn has_pending(&self) -> bool {
        self.pending.lock().is_some()
    }

    fn busy(&self) -> bool {
        self.in_flight.load(Ordering::Acquire) || self.has_pending()
    }

    fn reset(&self) {
        *self.pending.lock() = None;
        self.in_flight.store(false, Ordering::Release);
    }
}

/// Called after events the UI must handle even when it isn't drawing (minimized or hidden):
/// end of file and errors.
type EventWake = Arc<std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>>;

unsafe extern "C" fn on_mpv_render_update(cb_ctx: *mut c_void) {
    if cb_ctx.is_null() {
        return;
    }
    let state = unsafe { &*(cb_ctx as *const UpdateCallbackState) };
    state.frame_dirty.store(true, Ordering::Release);
    // libmpv forbids calling the mpv API from this callback, so only mark the seek done here;
    // the UI thread sends any pending seek from `flush_pending_seek` when it wakes.
    state.seeks.in_flight.store(false, Ordering::Release);
    (state.wakeup)();
}

struct ProcAddrBridge {
    resolver: Box<dyn Fn(&str) -> *const c_void + Send + Sync>,
}

unsafe extern "C" fn gl_get_proc_address(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if ctx.is_null() || name.is_null() {
        return ptr::null_mut();
    }
    let bridge = unsafe { &*(ctx as *const ProcAddrBridge) };
    let Ok(name_str) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return ptr::null_mut();
    };
    (bridge.resolver)(name_str) as *mut c_void
}

/// High-performance `libmpv` backend implementing `PlaybackBackend` with:
/// - Zero-allocation atomic position reads & dirty-versioned snapshots
/// - Coalesced in-flight seeking with fast-decode scrubbing mode
/// - OpenGL FBO rendering decoupled from UI repaints
pub struct MpvBackend {
    api: Arc<MpvApi>,
    handle: SendHandle,
    render_ctx: Mutex<Option<SendRenderCtx>>,
    callback_box: Mutex<Option<Box<UpdateCallbackState>>>,
    _proc_bridge: Mutex<Option<Box<ProcAddrBridge>>>,
    frame_dirty: Arc<AtomicBool>,
    snapshot: Arc<RwLock<PlaybackSnapshot>>,
    snapshot_version: Arc<AtomicU64>,
    position_bits: Arc<AtomicU64>,
    event_tx: Sender<PlaybackEvent>,
    event_rx: Receiver<PlaybackEvent>,
    running: Arc<AtomicBool>,
    event_thread: Mutex<Option<JoinHandle<()>>>,
    boost: Arc<AtomicBool>,
    api_version_str: String,
    seeks: Arc<SeekGate>,
    event_wake: EventWake,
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

        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err(PlaybackError::BackendUnavailable(
                "mpv_create returned null".into(),
            ));
        }

        // Seek and scrub settings; decoding and cache sizes stay at mpv's spec-compliant defaults.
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
            ("cache", "yes"),
            // Attached album art should not create a video surface or trigger aspect fitting.
            ("audio-display", "no"),
            ("audio-wait-open", "0"),
            ("sws-fast", "yes"),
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

        // Unbounded: only state changes go through it (positions are an atomic), so it stays
        // small, and an end-of-file or error must never be dropped while the UI isn't reading.
        let (event_tx, event_rx) = unbounded();
        let snapshot = Arc::new(RwLock::new(PlaybackSnapshot::default()));
        let snapshot_version = Arc::new(AtomicU64::new(1));
        let position_bits = Arc::new(AtomicU64::new(0.0f64.to_bits()));
        let running = Arc::new(AtomicBool::new(true));
        let frame_dirty = Arc::new(AtomicBool::new(false));
        let seeks = Arc::new(SeekGate::new());
        let event_wake: EventWake = Arc::new(std::sync::OnceLock::new());

        let boost = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(Self {
            boost: boost.clone(),
            api: api.clone(),
            handle: SendHandle(handle),
            render_ctx: Mutex::new(None),
            callback_box: Mutex::new(None),
            _proc_bridge: Mutex::new(None),
            frame_dirty,
            snapshot: snapshot.clone(),
            snapshot_version: snapshot_version.clone(),
            position_bits: position_bits.clone(),
            event_tx: event_tx.clone(),
            event_rx,
            running: running.clone(),
            event_thread: Mutex::new(None),
            api_version_str,
            seeks: seeks.clone(),
            event_wake: event_wake.clone(),
        });

        let thread_handle = SendHandle(handle);
        let join = std::thread::Builder::new()
            .name("mpv-events".into())
            .spawn(move || {
                run_event_loop(
                    api,
                    thread_handle,
                    snapshot,
                    snapshot_version,
                    position_bits,
                    event_tx,
                    running,
                    seeks,
                    event_wake,
                    boost,
                );
            })
            .expect("spawn mpv-events thread");
        *backend.event_thread.lock() = Some(join);

        Ok(backend)
    }

    pub fn api_version(&self) -> &str {
        &self.api_version_str
    }

    /// Zero-allocation atomic position read (avoids locking/cloning snapshot every frame).
    pub fn position_secs_fast(&self) -> f64 {
        f64::from_bits(self.position_bits.load(Ordering::Relaxed))
    }

    /// Monotonic version counter bumped only when non-position metadata/state changes.
    pub fn snapshot_version(&self) -> u64 {
        self.snapshot_version.load(Ordering::Acquire)
    }

    /// True while a seek is currently in flight or queued.
    pub fn is_seek_in_flight(&self) -> bool {
        self.seeks.busy()
    }

    /// Call `wake` after end-of-file and error events, so the app can handle them while it
    /// isn't drawing (minimized or hidden). Only the first call has an effect.
    pub fn set_event_wakeup(&self, wake: Box<dyn Fn() + Send + Sync>) {
        let _ = self.event_wake.set(wake);
    }

    /// Enable fast-decode optimizations while actively scrubbing (non-blocking async commands!).
    /// Skips non-reference B-frames & deblocking for 2-3x snappier GOP decode during drags.
    pub fn set_scrubbing_fast_mode(&self, active: bool) {
        let mode = if active { "nonref" } else { "default" };
        let _ = self.set_prop_async("vd-lavc-skiploopfilter", mode);
        let _ = self.set_prop_async("vd-lavc-skipframe", mode);
    }

    /// The open file was renamed on disk (mpv keeps its handle, so playback continues): point
    /// the snapshot at the new name. Without this the next snapshot refresh restores the old
    /// path. No-op if a different file is open by now.
    pub fn note_renamed(&self, old_path: &Path, new_path: &Path, new_title: &str) {
        let mut snap = self.snapshot.write();
        if snap.path.as_deref() != Some(old_path) {
            return;
        }
        snap.path = Some(new_path.to_path_buf());
        snap.title = new_title.to_string();
        drop(snap);
        self.bump_version();
    }

    /// Immediately dispatch any coalesced scrub seek once the previous frame finishes decoding,
    /// eliminating wait latency on the mpv event thread.
    pub fn flush_pending_seek(&self) {
        self.seeks.flush(&self.api, self.handle.0);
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
        let mut bridge = Box::new(ProcAddrBridge {
            resolver: Box::new(get_proc_addr),
        });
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
            frame_dirty: self.frame_dirty.clone(),
            seeks: self.seeks.clone(),
            wakeup: Box::new(wakeup_ui),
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

    /// Returns true ONLY when mpv has decoded a new video frame that needs rendering into our FBO.
    pub fn check_update(&self) -> bool {
        if !self.frame_dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        let guard = self.render_ctx.lock();
        let Some(ctx) = guard.as_ref() else {
            return false;
        };
        let flags = unsafe { (self.api.render_context_update)(ctx.0) };
        (flags & MPV_RENDER_UPDATE_FRAME) != 0
    }

    /// Render the current video frame into the given OpenGL FBO.
    pub fn render_to_fbo(&self, fbo: i32, width: i32, height: i32) {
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

    pub fn report_swap(&self) {
        let guard = self.render_ctx.lock();
        if let Some(ctx) = guard.as_ref() {
            unsafe {
                (self.api.render_context_report_swap)(ctx.0);
            }
        }
    }

    pub fn destroy_gl_render(&self) {
        let mut guard = self.render_ctx.lock();
        if let Some(ctx) = guard.take() {
            unsafe {
                (self.api.render_context_set_update_callback)(ctx.0, None, ptr::null_mut());
                (self.api.render_context_free)(ctx.0);
            }
        }
        *self.callback_box.lock() = None;
    }

    fn bump_version(&self) {
        self.snapshot_version.fetch_add(1, Ordering::Release);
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
    fn set_prop_async(&self, name: &str, val: &str) -> Result<(), PlaybackError> {
        self.run_cmd(&["set", name, val])
    }

    fn set_prop_str(&self, name: &str, val: &str) -> Result<(), PlaybackError> {
        self.set_prop_async(name, val)
    }

    fn set_prop_f64(&self, name: &str, val: f64) -> Result<(), PlaybackError> {
        self.set_prop_async(name, &format!("{val:.6}"))
    }

    fn set_prop_flag(&self, name: &str, val: bool) -> Result<(), PlaybackError> {
        self.set_prop_async(name, if val { "yes" } else { "no" })
    }
}

impl PlaybackBackend for MpvBackend {
    fn send(&self, cmd: PlaybackCommand) -> Result<(), PlaybackError> {
        match cmd {
            PlaybackCommand::Open {
                path,
                start_paused,
                start_secs,
            } => {
                if !path.exists() {
                    return Err(PlaybackError::FileNotFound(path.display().to_string()));
                }
                let title = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                {
                    let mut snap = self.snapshot.write();
                    snap.state = PlaybackState::Loading;
                    snap.path = Some(path.clone());
                    snap.title = title.clone();
                    snap.position_secs = start_secs.unwrap_or(0.0);
                    snap.duration_secs = 0.0;
                    snap.video_width = 0;
                    snap.video_height = 0;
                    snap.video_codec.clear();
                    snap.audio_codec.clear();
                    snap.active_hwdec.clear();
                    snap.tracks.clear();
                    snap.chapters.clear();
                }
                self.position_bits
                    .store(start_secs.unwrap_or(0.0).to_bits(), Ordering::Relaxed);
                self.bump_version();
                self.seeks.reset();

                let _ = self.set_prop_flag("pause", start_paused);
                if let Some(secs) = start_secs
                    && secs > 0.5
                {
                    let _ = self.set_prop_str("start", &format!("{secs:.3}"));
                } else {
                    let _ = self.set_prop_str("start", "none");
                }
                let path_str = path.to_string_lossy();
                self.run_cmd(&["loadfile", &path_str, "replace"])?;
                let _ = self
                    .event_tx
                    .try_send(PlaybackEvent::Opened { path, title });
            }
            PlaybackCommand::Play => {
                let is_ended = self.snapshot.read().state == PlaybackState::Ended;
                if is_ended {
                    let _ = self.run_cmd(&["seek", "0", "absolute+exact"]);
                }
                self.set_prop_flag("pause", false)?;
            }
            PlaybackCommand::Pause => {
                self.set_prop_flag("pause", true)?;
            }
            PlaybackCommand::TogglePause => {
                let state = self.snapshot.read().state.clone();
                if state == PlaybackState::Ended {
                    let _ = self.run_cmd(&["seek", "0", "absolute+exact"]);
                    self.set_prop_flag("pause", false)?;
                } else {
                    let playing = state == PlaybackState::Playing;
                    self.set_prop_flag("pause", playing)?;
                }
            }
            PlaybackCommand::Stop => {
                self.run_cmd(&["stop"])?;
                let mut snap = self.snapshot.write();
                snap.state = PlaybackState::Empty;
                snap.path = None;
                snap.title.clear();
                self.bump_version();
            }
            PlaybackCommand::Seek { target_secs, mode } => {
                self.seeks
                    .submit(&self.api, self.handle.0, target_secs.max(0.0), mode)?;
            }
            PlaybackCommand::SeekRelative { delta_secs, mode } => {
                let delta = format!("{delta_secs:.6}");
                let flag = match mode {
                    SeekMode::Keyframe => "relative+keyframes",
                    SeekMode::Accurate => "relative+exact",
                };
                *self.seeks.pending.lock() = None;
                self.seeks.mark_sent(mode);
                self.run_cmd(&["seek", &delta, flag])?;
            }
            PlaybackCommand::StepFrame(dir) => match dir {
                StepDirection::Forward => self.run_cmd(&["frame-step"])?,
                StepDirection::Backward => self.run_cmd(&["frame-back-step"])?,
            },
            PlaybackCommand::SetVolume(v) => {
                let clamped = v.clamp(0.0, 200.0);
                if self.boost.load(Ordering::Acquire) {
                    // mpv's own volume is downstream of af. Put excess gain *before*
                    // the limiter so the output cannot clip at high settings.
                    let gain = (clamped / 100.).max(1.);
                    let prev = self.snapshot.read().volume;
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
                self.snapshot.write().volume = clamped;
                self.bump_version();
            }
            PlaybackCommand::SetMute(m) => {
                self.set_prop_flag("mute", m)?;
                self.snapshot.write().muted = m;
                self.bump_version();
            }
            PlaybackCommand::SetRate(r) => {
                let clamped = r.clamp(0.1, 8.0);
                self.set_prop_f64("speed", clamped)?;
                self.snapshot.write().rate = clamped;
                self.bump_version();
            }
            PlaybackCommand::SelectAudioTrack(id) => {
                match id {
                    Some(i) => self.set_prop_str("aid", &i.to_string())?,
                    None => self.set_prop_str("aid", "no")?,
                }
                // `set_prop_str` is async; optimistically update `selected` now instead of
                // reading a stale `track-list`. The `aid` property observer reconciles with
                // mpv once the core thread applies the switch.
                {
                    let mut snap = self.snapshot.write();
                    for t in &mut snap.tracks {
                        if t.kind == TrackKind::Audio {
                            t.selected = id == Some(t.id);
                        }
                    }
                }
                self.bump_version();
            }
            PlaybackCommand::SelectSubtitleTrack(id) => {
                match id {
                    Some(i) => self.set_prop_str("sid", &i.to_string())?,
                    None => self.set_prop_str("sid", "no")?,
                }
                {
                    let mut snap = self.snapshot.write();
                    for t in &mut snap.tracks {
                        if t.kind == TrackKind::Subtitle {
                            t.selected = id == Some(t.id);
                        }
                    }
                }
                self.bump_version();
            }
            PlaybackCommand::AddExternalSubtitle(path) => {
                let p = path.to_string_lossy();
                self.run_cmd(&["sub-add", &p, "select"])?;
            }
            PlaybackCommand::SetSubtitleDelay(secs) => {
                self.set_prop_f64("sub-delay", secs)?;
                self.snapshot.write().subtitle_delay = secs;
                self.bump_version();
            }
            PlaybackCommand::SetAudioDelay(secs) => {
                self.set_prop_f64("audio-delay", secs)?;
                self.snapshot.write().audio_delay = secs;
                self.bump_version();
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
                self.set_prop_str("video-rotate", &rotation.to_string())?;
            }
            PlaybackCommand::SetSubtitles {
                languages,
                size,
                position,
                outline,
                background,
            } => {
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
                self.boost.store(on, Ordering::Release);
                let volume = self.snapshot.read().volume;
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
                self.snapshot.write().fit_mode = mode;
                self.bump_version();
            }
            PlaybackCommand::SetLoopFile(loop_on) => {
                self.set_prop_str("loop-file", if loop_on { "inf" } else { "no" })?;
                self.snapshot.write().loop_file = loop_on;
                self.bump_version();
            }
            PlaybackCommand::SetHardwareDecode(enable) => {
                self.set_prop_str("hwdec", if enable { "auto-safe" } else { "no" })?;
                self.snapshot.write().hwdec_enabled = enable;
                self.bump_version();
            }
        }
        Ok(())
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        let mut s = self.snapshot.read().clone();
        s.position_secs = self.position_secs_fast();
        s
    }

    fn subscribe(&self) -> Receiver<PlaybackEvent> {
        self.event_rx.clone()
    }
}

impl Drop for MpvBackend {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.destroy_gl_render();
        unsafe {
            let cmd = CString::new("quit").unwrap();
            let args = [cmd.as_ptr(), ptr::null()];
            let _ = (self.api.command_async)(self.handle.0, 0, args.as_ptr());
        }
        if let Some(join) = self.event_thread.lock().take() {
            let _ = join.join();
        }
        unsafe {
            (self.api.terminate_destroy)(self.handle.0);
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
    snapshot: &RwLock<PlaybackSnapshot>,
    snapshot_version: &AtomicU64,
    event_tx: &Sender<PlaybackEvent>,
) {
    let width = get_prop_string(api, handle, "dwidth").and_then(|s| s.parse::<u32>().ok());
    let height = get_prop_string(api, handle, "dheight").and_then(|s| s.parse::<u32>().ok());
    let codec = get_prop_string(api, handle, "video-codec").unwrap_or_default();
    let audio = get_prop_string(api, handle, "audio-codec-name").unwrap_or_default();
    let hwdec = get_prop_string(api, handle, "hwdec-current").unwrap_or_default();
    tracing::debug!(?width, ?height, %codec, %hwdec, "displayed video changed");

    let mut snap = snapshot.write();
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
    snapshot_version.fetch_add(1, Ordering::Release);
    if w > 0 && h > 0 {
        let _ = event_tx.try_send(PlaybackEvent::VideoDimensions {
            width: w,
            height: h,
        });
    }
    let _ = event_tx.try_send(ev);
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
    target_secs: f64,
    mode: SeekMode,
) -> Result<(), PlaybackError> {
    let target = format!("{:.6}", target_secs.max(0.0));
    let flag = match mode {
        SeekMode::Keyframe => "absolute+keyframes",
        SeekMode::Accurate => "absolute+exact",
    };
    let c0 = CString::new("seek").unwrap();
    let c1 = CString::new(target).unwrap();
    let c2 = CString::new(flag).unwrap();
    let ptrs = [c0.as_ptr(), c1.as_ptr(), c2.as_ptr(), ptr::null()];
    let rc = unsafe { (api.command_async)(handle, 0, ptrs.as_ptr()) };
    if rc < 0 {
        return Err(PlaybackError::CommandFailed(api.err_str(rc)));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_event_loop(
    api: Arc<MpvApi>,
    handle: SendHandle,
    snapshot: Arc<RwLock<PlaybackSnapshot>>,
    snapshot_version: Arc<AtomicU64>,
    position_bits: Arc<AtomicU64>,
    event_tx: Sender<PlaybackEvent>,
    running: Arc<AtomicBool>,
    seeks: Arc<SeekGate>,
    event_wake: EventWake,
    boost: Arc<AtomicBool>,
) {
    let wake = || {
        if let Some(w) = event_wake.get() {
            w();
        }
    };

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
                snapshot.write().state = PlaybackState::Loading;
                snapshot_version.fetch_add(1, Ordering::Release);
                let _ = event_tx.try_send(PlaybackEvent::StateChanged(PlaybackState::Loading));
            }
            MPV_EVENT_FILE_LOADED => {
                refresh_tracks(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
                refresh_chapters(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
                refresh_displayed_video(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
                let paused = get_prop_string(&api, handle.0, "pause")
                    .as_deref()
                    .is_some_and(|s| s == "yes");
                let st = if paused {
                    PlaybackState::ReadyPaused
                } else {
                    PlaybackState::Playing
                };
                snapshot.write().state = st.clone();
                snapshot_version.fetch_add(1, Ordering::Release);
                let _ = event_tx.try_send(PlaybackEvent::StateChanged(st));
            }
            MPV_EVENT_SEEK => {
                snapshot.write().state = PlaybackState::Seeking;
                snapshot_version.fetch_add(1, Ordering::Release);
            }
            MPV_EVENT_PLAYBACK_RESTART => {
                seeks.completed(&api, handle.0);
                refresh_displayed_video(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
                let paused = get_prop_string(&api, handle.0, "pause")
                    .as_deref()
                    .is_some_and(|s| s == "yes");
                let st = if paused {
                    PlaybackState::ReadyPaused
                } else {
                    PlaybackState::Playing
                };
                snapshot.write().state = st.clone();
                snapshot_version.fetch_add(1, Ordering::Release);
                let _ = event_tx.try_send(PlaybackEvent::StateChanged(st));
            }
            MPV_EVENT_END_FILE => {
                if !ev.data.is_null() {
                    let ef = unsafe { &*(ev.data as *const mpv_event_end_file) };
                    if ef.reason == MPV_END_FILE_REASON_ERROR {
                        let msg = api.err_str(ef.error);
                        snapshot.write().state = PlaybackState::Failed(msg.clone());
                        snapshot_version.fetch_add(1, Ordering::Release);
                        let _ = event_tx.try_send(PlaybackEvent::Error(msg));
                        wake();
                    } else if ef.reason == MPV_END_FILE_REASON_EOF {
                        snapshot.write().state = PlaybackState::Ended;
                        snapshot_version.fetch_add(1, Ordering::Release);
                        let _ = event_tx.try_send(PlaybackEvent::EndOfStream);
                        wake();
                    }
                }
            }
            MPV_EVENT_VIDEO_RECONFIG => {
                refresh_displayed_video(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if ev.data.is_null() {
                    continue;
                }
                // `aid` / `sid` are observed with MPV_FORMAT_NONE (null data pointer), so
                // handle track/chapter refresh notifications before the data-pointer check.
                match ev.reply_userdata {
                    14 | 16 | 17 => {
                        refresh_tracks(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
                        wake();
                        continue;
                    }
                    15 => {
                        refresh_chapters(&api, handle.0, &snapshot, &snapshot_version, &event_tx);
                        wake();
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
                            snapshot_version.fetch_add(1, Ordering::Release);
                            let _ = event_tx.try_send(PlaybackEvent::Duration(dur));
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
                            snapshot_version.fetch_add(1, Ordering::Release);
                            let _ = event_tx.try_send(PlaybackEvent::StateChanged(st));
                        }
                    }
                    4 if prop.format == MPV_FORMAT_FLAG => {
                        let eof = unsafe { *(prop.data as *const c_int) } != 0;
                        if eof {
                            snapshot.write().state = PlaybackState::Ended;
                            snapshot_version.fetch_add(1, Ordering::Release);
                            let _ = event_tx.try_send(PlaybackEvent::EndOfStream);
                            wake();
                        }
                    }
                    5 if prop.format == MPV_FORMAT_FLAG => {
                        let buf = unsafe { *(prop.data as *const c_int) } != 0;
                        let _ = event_tx.try_send(PlaybackEvent::Buffering(buf));
                    }
                    6 if prop.format == MPV_FORMAT_DOUBLE => {
                        let vol = unsafe { *(prop.data as *const f64) };
                        if vol.is_finite() && !boost.load(Ordering::Acquire) {
                            snapshot.write().volume = vol;
                            snapshot_version.fetch_add(1, Ordering::Release);
                        }
                    }
                    7 if prop.format == MPV_FORMAT_FLAG => {
                        let muted = unsafe { *(prop.data as *const c_int) } != 0;
                        snapshot.write().muted = muted;
                        snapshot_version.fetch_add(1, Ordering::Release);
                    }
                    8 if prop.format == MPV_FORMAT_DOUBLE => {
                        let spd = unsafe { *(prop.data as *const f64) };
                        if spd.is_finite() {
                            snapshot.write().rate = spd;
                            snapshot_version.fetch_add(1, Ordering::Release);
                        }
                    }
                    9 if prop.format == MPV_FORMAT_INT64 => {
                        let w = unsafe { *(prop.data as *const i64) }.max(0) as u32;
                        let mut snap = snapshot.write();
                        snap.video_width = w;
                        let h = snap.video_height;
                        drop(snap);
                        snapshot_version.fetch_add(1, Ordering::Release);
                        if w > 0 && h > 0 {
                            let _ = event_tx.try_send(PlaybackEvent::VideoDimensions {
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
                        snapshot_version.fetch_add(1, Ordering::Release);
                        if w > 0 && h > 0 {
                            let _ = event_tx.try_send(PlaybackEvent::VideoDimensions {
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
                        snapshot_version.fetch_add(1, Ordering::Release);
                        let _ = event_tx.try_send(ev_dec);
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

fn refresh_tracks(
    api: &MpvApi,
    handle: *mut mpv_handle,
    snapshot: &Arc<RwLock<PlaybackSnapshot>>,
    snapshot_version: &Arc<AtomicU64>,
    event_tx: &Sender<PlaybackEvent>,
) {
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
    snapshot.write().tracks = tracks.clone();
    snapshot_version.fetch_add(1, Ordering::Release);
    let _ = event_tx.try_send(PlaybackEvent::TracksChanged(tracks));
}

fn refresh_chapters(
    api: &MpvApi,
    handle: *mut mpv_handle,
    snapshot: &Arc<RwLock<PlaybackSnapshot>>,
    snapshot_version: &Arc<AtomicU64>,
    event_tx: &Sender<PlaybackEvent>,
) {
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
    snapshot.write().chapters = chapters.clone();
    snapshot_version.fetch_add(1, Ordering::Release);
    let _ = event_tx.try_send(PlaybackEvent::ChaptersChanged(chapters));
}
