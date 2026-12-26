#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crashlog;
mod fsutil;
mod icons;
mod input;
mod persist;
mod platform;
mod single_instance;
mod state;
mod stills;
mod transport;
mod ui;
mod updater;

use egui::ViewportId;
use glow::HasContext;
use media_core::{PlaybackCommand, PlaybackState, SeekMode, StepDirection};
use platform::gl;
use state::{ActivePopover, AppState, RepaintHint};
use std::ffi::{CString, c_void};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowAttributes, WindowId};

#[derive(Debug, Clone)]
enum UserEvent {
    Media(souvlaki::MediaControlEvent),
    MpvFrameReady,
    /// The second player has news about the pictures it decodes ahead.
    StillReady,
    BgWake,
    ExternalOpen(Vec<PathBuf>),
    /// The OS asked the app to quit (macOS Cmd+Q / Dock "Quit"); run the normal shutdown.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    QuitRequested,
}

/// Offscreen OpenGL FBO cache for libmpv video frames.
/// Decouples UI repaints (mouse hover, HUD fades, dialogs) from `mpv_render_context_render`
/// so UI runs at locked 60–144 FPS with ZERO decoder lock contention!
pub(crate) struct VideoFbo {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) valid: bool,
}

impl VideoFbo {
    pub(crate) fn new(gl: &glow::Context) -> Self {
        unsafe {
            let fbo = gl.create_framebuffer().expect("create video FBO");
            let tex = gl.create_texture().expect("create video texture");
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            Self {
                fbo,
                tex,
                width: 0,
                height: 0,
                valid: false,
            }
        }
    }

    pub(crate) fn ensure_size(&mut self, gl: &glow::Context, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 || (self.width == w && self.height == h) {
            return false;
        }
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.tex),
                0,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        self.width = w;
        self.height = h;
        self.valid = false;
        true
    }

    pub(crate) fn raw_id(&self) -> i32 {
        self.fbo.0.get() as i32
    }

    /// Copy the whole picture into a smaller one.
    pub(crate) fn shrink_to(&self, gl: &glow::Context, to: &VideoFbo) {
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to.fbo));
            gl.blit_framebuffer(
                0,
                0,
                self.width,
                self.height,
                0,
                0,
                to.width,
                to.height,
                glow::COLOR_BUFFER_BIT,
                glow::LINEAR,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }

    fn blit_to_default(&self, gl: &glow::Context, w: i32, h: i32) {
        // Same size: a 1:1 copy. Matching aspect (e.g. mid-zoom animation with ±1 px rounding):
        // fill cleanly with linear filtering to avoid 1 px black-bar flicker. Otherwise fit
        // letterboxed (e.g. aspect-lock closing in from a mismatched window aspect).
        let same_aspect = self.height > 0
            && h > 0
            && ((w as f32 / h as f32) - (self.width as f32 / self.height as f32)).abs() < 0.02;
        let (x0, y0, x1, y1, filter) = if (self.width, self.height) == (w, h) {
            (0, 0, w, h, glow::NEAREST)
        } else if same_aspect {
            (0, 0, w, h, glow::LINEAR)
        } else {
            let s = (w as f32 / self.width as f32).min(h as f32 / self.height as f32);
            let dw = (self.width as f32 * s).round() as i32;
            let dh = (self.height as f32 * s).round() as i32;
            let (x, y) = ((w - dw) / 2, (h - dh) / 2);
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            (x, y, x + dw, y + dh, glow::LINEAR)
        };
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.blit_framebuffer(
                0,
                0,
                self.width,
                self.height,
                x0,
                y0,
                x1,
                y1,
                glow::COLOR_BUFFER_BIT,
                filter,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }

    pub(crate) fn destroy(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
}

struct GlRuntime {
    window: Arc<Window>,
    context: gl::Context,
    gl: Arc<glow::Context>,
    video_fbo: VideoFbo,
    /// Counting from the first file opened, the one it shows.
    file: u64,
    /// Which of mpv's cores drew it, and the picture the other one has ready.
    core: usize,
    next_fbo: VideoFbo,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_painter: egui_glow::Painter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FsPhase {
    Idle,
    FadeIn { entering: bool },
    HoldAfterSwitch(Instant),
    FadeOut,
}

struct NormalWindow {
    size: winit::dpi::PhysicalSize<u32>,
    position: Option<winit::dpi::PhysicalPosition<i32>>,
    fullscreen: bool,
    maximized: bool,
}

struct VideApp {
    normal_window: Option<NormalWindow>,
    /// Target window state held while animating back out of PiP (restores maximize/fullscreen
    /// on finish and preserves exact original placement if PiP is re-entered mid-exit).
    pip_exit_saved: Option<NormalWindow>,
    pip_dwm_disabled: bool,
    topmost: bool,
    transport: transport::Session,
    space_key: Option<KeyCode>,
    proxy: EventLoopProxy<UserEvent>,
    initial_paths: Vec<PathBuf>,
    /// The size of the video given at launch, read while the window system starts.
    first_size: Option<JoinHandle<Option<(u32, u32)>>>,
    state: AppState,
    /// Takes the files of later launches.
    listening: single_instance::Listening,
    /// Until there is a window.
    driver: Option<gl::Driver>,
    gl_rt: Option<GlRuntime>,
    stills: stills::StillStore,
    /// How long the display kept the last frame waiting. Time to decode pictures ahead.
    display_wait: Duration,
    modifiers: ModifiersState,
    last_frame_time: Instant,
    /// Whether the previous frame scheduled the next one at animation cadence. When it did not,
    /// the loop slept until an input event, and the time since the last frame is idle time.
    frames_continuous: bool,
    egui_repaint_after: Duration,
    pending_resize_dir: Option<ResizeDirection>,
    cursor_hidden: bool,
    dropped_batch: Vec<PathBuf>,
    last_drop_time: Option<Instant>,
    // Fullscreen transition & maximized-window restore tracking
    fs_phase: FsPhase,
    fs_veil_t: f32,
    was_maximized_before_fs: bool,
    surface_size: (u32, u32),
    last_min_inner_size: (u32, u32),
    /// `Window::is_maximized()` is NOT free: on macOS winit implements it by temporarily
    /// swapping the borderless window's style mask, which rebuilds the whole AppKit title-bar
    /// view tree (~5 ms per call). Cache it and re-query only after geometry changes.
    maximized_dirty: bool,
    /// macOS: aspect ratio and traffic-light alpha last pushed to AppKit.
    #[cfg(target_os = "macos")]
    applied_aspect: Option<f64>,
    #[cfg(target_os = "macos")]
    traffic_alpha: f64,
    /// Linux: when to snap the window back to the video aspect after an interactive resize.
    /// Neither Wayland nor winit's X11 backend can constrain the aspect during the drag.
    #[cfg(all(unix, not(target_os = "macos")))]
    aspect_snap_at: Option<Instant>,
    /// Window closing in on the video aspect after the lock setting was switched on, or
    /// smoothly resizing to a WindowZoom preset (`Alt+\``, `Alt+1`..`Alt+4`).
    resize_anim: Option<platform::ResizeAnim>,
    pending_window_zoom: Option<platform::WindowZoom>,
    /// Zoom preset requested while fullscreen; applied behind the veil as fullscreen exits.
    zoom_after_fs_exit: Option<platform::WindowZoom>,
    /// True once the user has manually resized the window (border drag or `Alt+\``/`Alt+1..4`)
    /// during this session: subsequent video switches then keep their chosen footprint instead
    /// of re-applying `default_video_size`.
    user_resized_window: bool,
    /// Guards against re-entrant `render_frame` calls when `SetWindowPos` / resize events
    /// fire synchronously during a resize animation step.
    in_render_frame: bool,
    /// The window is minimized or fully covered, so redraws (and with them `AppState::poll`)
    /// may not happen; background events are then polled directly.
    occluded: bool,
    /// True once the initial hidden window has been revealed; prevents startup geometry
    /// events from overwriting the persisted placement before restore completes.
    window_revealed: bool,
    /// Last known non-fullscreen window placement (Windows/Linux) for restoring across launches.
    last_window_placement: Option<media_library::SavedWindowPlacement>,
    /// Last placement already queued to SQLite so unchanged moves/resizes don't re-write.
    last_persisted_placement: Option<media_library::SavedWindowPlacement>,
    /// Debounced deadline to persist window placement after moving/resizing.
    placement_save_at: Option<Instant>,
}

impl VideApp {
    fn new(
        proxy: EventLoopProxy<UserEvent>,
        listening: single_instance::Listening,
        driver: gl::Driver,
        initial_paths: Vec<PathBuf>,
        first_size: Option<JoinHandle<Option<(u32, u32)>>>,
    ) -> Self {
        let wake_proxy = proxy.clone();
        let wakeup: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = wake_proxy.send_event(UserEvent::BgWake);
        });
        Self {
            proxy,
            initial_paths,
            first_size,
            state: AppState::new(wakeup),
            transport: Default::default(),
            normal_window: None,
            pip_exit_saved: None,
            pip_dwm_disabled: false,
            topmost: false,
            space_key: None,
            listening,
            driver: Some(driver),
            gl_rt: None,
            stills: Default::default(),
            display_wait: Duration::ZERO,
            modifiers: ModifiersState::empty(),
            last_frame_time: Instant::now(),
            frames_continuous: false,
            egui_repaint_after: Duration::MAX,
            pending_resize_dir: None,
            cursor_hidden: false,
            dropped_batch: Vec::new(),
            last_drop_time: None,
            fs_phase: FsPhase::Idle,
            fs_veil_t: 0.0,
            was_maximized_before_fs: false,
            surface_size: (0, 0),
            last_min_inner_size: (540, 340),
            maximized_dirty: true,
            #[cfg(target_os = "macos")]
            applied_aspect: None,
            #[cfg(target_os = "macos")]
            traffic_alpha: 1.0,
            #[cfg(all(unix, not(target_os = "macos")))]
            aspect_snap_at: None,
            resize_anim: None,
            pending_window_zoom: None,
            zoom_after_fs_exit: None,
            user_resized_window: false,
            in_render_frame: false,
            occluded: false,
            window_revealed: false,
            last_window_placement: None,
            last_persisted_placement: None,
            placement_save_at: None,
        }
    }

    fn init_window_and_gl(&mut self, event_loop: &ActiveEventLoop) {
        let Some(driver) = self.driver.take() else {
            return;
        };
        let win_attrs = WindowAttributes::default()
            .with_title("vide")
            .with_decorations(platform::NATIVE_DECORATIONS)
            .with_visible(false)
            .with_inner_size(LogicalSize::new(1240.0, 720.0))
            .with_min_inner_size(LogicalSize::new(540.0, 340.0));
        // Hide the menu bar and Dock outright in fullscreen (not auto-reveal on hover), matching
        // a Win32 borderless fullscreen window.
        #[cfg(target_os = "macos")]
        let win_attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            // Native traffic lights over a transparent title bar; content fills the window.
            win_attrs
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true)
                .with_borderless_game(true)
        };

        let (window, setup) = driver.create_window(event_loop, win_attrs);
        let window = Arc::new(window);
        platform::configure_borderless_window(&window);
        #[cfg(target_os = "macos")]
        platform::macos::install_resize_constraint(&window);

        let saved_placement = if cfg!(target_os = "macos") {
            None
        } else {
            self.state
                .library
                .as_ref()
                .and_then(|l| l.load_window_placement())
        };
        let restore_maximized = platform::restore_window_placement(&window, saved_placement);
        self.last_window_placement = saved_placement;
        self.last_persisted_placement = saved_placement;
        // A slow disk may still be reading. The window then takes its shape with the first picture.
        if let Some(first) = self.first_size.take().filter(JoinHandle::is_finished)
            && let Ok(Some((vw, vh))) = first.join()
            && !restore_maximized
        {
            self.last_min_inner_size = (480, 270);
            window.set_min_inner_size(Some(LogicalSize::new(480.0, 270.0)));
            platform::apply_open_video_size(
                &window,
                vw,
                vh,
                self.state.settings.lock_aspect_ratio,
                self.state.settings.default_video_size,
            );
        }
        if platform::WINDOW_PAINTS_ITSELF {
            self.reveal(&window, restore_maximized);
        }

        let egui_ctx = egui::Context::default();
        ui::apply_artcraft_theme(&egui_ctx);
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );

        let context = setup.create_context(&window);
        let gl = Arc::new(unsafe { glow::Context::from_loader_function_cstr(context.loader()) });

        let video_fbo = VideoFbo::new(&gl);

        if let Some(backend) = &self.state.backend {
            let proxy_wake = self.proxy.clone();
            let res = backend.init_gl_render(
                gl_resolver(&context),
                move || {
                    let _ = proxy_wake.send_event(UserEvent::MpvFrameReady);
                },
                native_display(&window),
            );
            if let Err(e) = res {
                self.state.backend_error = Some(e.to_string());
            }
        }

        // mpv opens the file while the rest is set up.
        #[cfg(target_os = "macos")]
        self.initial_paths
            .extend(platform::macos::take_launch_opens());
        if !self.initial_paths.is_empty() {
            self.state.direct_launch_loading = true;
            let paths = std::mem::take(&mut self.initial_paths);
            self.state.open_paths(paths);
        }

        let egui_painter = egui_glow::Painter::new(gl.clone(), "", None, false)
            .unwrap_or_else(|e| crashlog::fatal(format!("vide needs an OpenGL 3.2 (or newer) graphics driver.\n\nCould not set up drawing: {e}")));
        context.compile_ahead();

        self.gl_rt = Some(GlRuntime {
            window: window.clone(),
            context,
            file: 0,
            core: 0,
            next_fbo: VideoFbo::new(&gl),
            gl,
            video_fbo,
            egui_ctx,
            egui_state,
            egui_painter,
        });

        self.render_frame();
        if !self.window_revealed {
            // Pre-render & swap a second dark frame so that the window never flashes white.
            self.render_frame();
            self.reveal(&window, restore_maximized);
            if restore_maximized {
                self.render_frame();
            }
        }
        window.request_redraw();
    }

    fn reveal(&mut self, window: &Window, maximized: bool) {
        platform::reveal_window(window, maximized);
        window.focus_window();
        self.window_revealed = true;
        self.maximized_dirty = true;
    }

    fn render_frame(&mut self) {
        if self.in_render_frame {
            return;
        }
        self.in_render_frame = true;
        self.render_frame_inner();
        self.in_render_frame = false;
    }

    fn render_frame_inner(&mut self) {
        let now = Instant::now();
        // After an idle wait, the gap since the last frame is not animation time. A click is a
        // press and a release ~100 ms apart with no frames between, so animations started by the
        // release (popovers, export sheet, trim morph, ...) would skip most of their first step.
        // Advance them by one 60 Hz frame instead.
        let max_dt = if self.frames_continuous {
            0.08
        } else {
            1.0 / 60.0
        };
        let dt = (now - self.last_frame_time)
            .as_secs_f32()
            .clamp(0.001, max_dt);
        self.last_frame_time = now;

        if !self.dropped_batch.is_empty()
            && self
                .last_drop_time
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(60))
        {
            let batch = std::mem::take(&mut self.dropped_batch);
            self.last_drop_time = None;
            self.state.open_dropped(batch);
        }

        self.state.poll();

        let Some(rt) = self.gl_rt.as_mut() else {
            return;
        };

        self.transport.sync(&self.state, &rt.window, &self.proxy);
        if !self.state.is_video_view_active() || self.state.is_audio_only() {
            self.state.player.compact = false
        }
        let compact = self.state.player.compact;
        let top = compact
            || self.state.player.pinned
            || (self.state.settings.preferences.pin_playing
                && self.state.snapshot.state == PlaybackState::Playing);
        if top != self.topmost {
            rt.window.set_window_level(if top {
                winit::window::WindowLevel::AlwaysOnTop
            } else {
                winit::window::WindowLevel::Normal
            });
            self.topmost = top;
        }
        if compact && self.normal_window.is_none() {
            let saved = if let Some(prev) = self.pip_exit_saved.take() {
                prev
            } else {
                let fullscreen = platform::is_fullscreen(&rt.window);
                let maximized = if fullscreen {
                    self.was_maximized_before_fs
                } else {
                    rt.window.is_maximized()
                };
                if fullscreen || maximized {
                    platform::set_dwm_transitions_disabled(&rt.window, true);
                    self.pip_dwm_disabled = true;
                }
                if fullscreen {
                    platform::set_fullscreen(&rt.window, false);
                }
                if maximized {
                    #[cfg(windows)]
                    platform::sync_win_maximized(&rt.window, false);
                    #[cfg(not(windows))]
                    rt.window.set_maximized(false);
                }
                NormalWindow {
                    size: rt.window.inner_size(),
                    position: rt.window.outer_position().ok(),
                    fullscreen,
                    maximized,
                }
            };
            self.normal_window = Some(saved);
            self.resize_anim = None;
            rt.window
                .set_min_inner_size(Some(LogicalSize::new(240., 135.)));
            self.last_min_inner_size = (240, 135);
            let scale = rt.window.scale_factor().max(1.0);
            let ratio = self.state.snapshot.video_width.max(1) as f64
                / self.state.snapshot.video_height.max(1) as f64;
            let w_log = (360.0_f64.min(420. * ratio)).max(240.);
            let h_log = (w_log / ratio).max(135.);
            let target_px = winit::dpi::PhysicalSize::new(
                (w_log * scale).round().max(1.0) as u32,
                (h_log * scale).round().max(1.0) as u32,
            );
            if let Some(anim) = platform::ResizeAnim::begin_to(
                &rt.window,
                target_px,
                None,
                Duration::from_millis(220),
            ) {
                self.resize_anim = Some(anim);
            } else {
                let _ = rt.window.request_inner_size(LogicalSize::new(w_log, h_log));
            }
            self.maximized_dirty = true;
        } else if !compact && let Some(saved) = self.normal_window.take() {
            let (target_size, target_pos) = if saved.maximized && !saved.fullscreen {
                let (wx, wy, ww, wh) = platform::work_area_rect(&rt.window);
                (
                    winit::dpi::PhysicalSize::new(ww, wh),
                    Some(winit::dpi::PhysicalPosition::new(wx, wy)),
                )
            } else {
                (saved.size, saved.position)
            };
            if let Some(anim) = platform::ResizeAnim::begin_to(
                &rt.window,
                target_size,
                target_pos,
                Duration::from_millis(220),
            ) {
                self.resize_anim = Some(anim);
                self.pip_exit_saved = Some(saved);
            } else {
                let _ = rt.window.request_inner_size(saved.size);
                if let Some(pos) = saved.position {
                    rt.window.set_outer_position(pos);
                }
                if saved.maximized {
                    rt.window.set_maximized(true);
                }
                if saved.fullscreen {
                    self.state.req_toggle_fullscreen = true;
                }
            }
            self.maximized_dirty = true;
        }

        // Advance cinema-grade fullscreen darken/reveal transition (fixes maximized -> fullscreen glitch!)
        if self.state.req_toggle_fullscreen {
            self.state.req_toggle_fullscreen = false;
            if self.fs_phase == FsPhase::Idle {
                let entering = !platform::is_fullscreen(&rt.window);
                self.fs_phase = FsPhase::FadeIn { entering };
            }
        }
        match self.fs_phase {
            FsPhase::Idle => {
                self.fs_veil_t = 0.0;
            }
            FsPhase::FadeIn { entering } => {
                self.fs_veil_t = (self.fs_veil_t + dt / 0.070).min(1.0);
                if self.fs_veil_t >= 1.0 {
                    // Silence Win32's native maximize/restore animation during the atomic geometry swap
                    // so maximized <-> fullscreen plays ONLY our single smooth ArtCraft veil fade!
                    platform::set_dwm_transitions_disabled(&rt.window, true);
                    if entering {
                        // Snapshot the normal/maximized placement BEFORE leaving maximize or
                        // resizing into fullscreen so quitting from fullscreen never overwrites
                        // the user's restored window position.
                        if self.window_revealed {
                            #[cfg(target_os = "macos")]
                            platform::macos::save_window_frame(&rt.window);
                            if let Some(p) = platform::capture_window_placement(
                                &rt.window,
                                self.last_window_placement,
                            ) {
                                self.last_window_placement = Some(p);
                            }
                        }
                        self.zoom_after_fs_exit = None;
                        // macOS simple fullscreen saves and restores the exact pre-fullscreen
                        // frame (zoomed or not) itself, so only Win32 needs the maximize swap.
                        if self.state.is_maximized && !cfg!(target_os = "macos") {
                            self.was_maximized_before_fs = true;
                            platform::sync_win_maximized(&rt.window, false);
                        } else {
                            self.was_maximized_before_fs = false;
                        }
                        platform::set_fullscreen(&rt.window, true);
                        rt.video_fbo.valid = false;
                    } else {
                        platform::set_fullscreen(&rt.window, false);
                        rt.video_fbo.valid = false;
                        if let Some(zoom) = self.zoom_after_fs_exit.take() {
                            self.was_maximized_before_fs = false;
                            let (vw, vh) = (
                                self.state.snapshot.video_width,
                                self.state.snapshot.video_height,
                            );
                            if vw > 0
                                && vh > 0
                                && let Some(target) =
                                    platform::video_zoom_size(&rt.window, vw, vh, zoom)
                            {
                                platform::set_window_size_centered(&rt.window, target);
                            }
                        } else if cfg!(target_os = "macos") {
                            // Frame restored by AppKit; nothing to re-fit.
                        } else if self.was_maximized_before_fs {
                            self.was_maximized_before_fs = false;
                            platform::sync_win_maximized(&rt.window, true);
                        } else if self.state.snapshot.video_width > 0
                            && self.state.snapshot.video_height > 0
                        {
                            platform::fit_window_to_video_aspect(
                                &rt.window,
                                self.state.snapshot.video_width,
                                self.state.snapshot.video_height,
                                self.state.settings.lock_aspect_ratio,
                            );
                        }
                    }
                    self.maximized_dirty = true;
                    self.fs_phase = FsPhase::HoldAfterSwitch(Instant::now());
                }
            }
            FsPhase::HoldAfterSwitch(started) => {
                #[cfg(target_os = "macos")]
                {
                    use winit::platform::macos::WindowExtMacOS;
                    if rt.window.simple_fullscreen() {
                        platform::macos::fill_screen(&rt.window);
                    }
                }
                if started.elapsed() >= Duration::from_millis(35) {
                    platform::set_dwm_transitions_disabled(&rt.window, false);
                    self.fs_phase = FsPhase::FadeOut;
                }
            }
            FsPhase::FadeOut => {
                self.fs_veil_t = (self.fs_veil_t - dt / 0.165).max(0.0);
                if self.fs_veil_t <= 0.001 {
                    self.fs_veil_t = 0.0;
                    self.fs_phase = FsPhase::Idle;
                }
            }
        }
        let vt = self.fs_veil_t;
        self.state.fs_veil_alpha = (vt * vt * (3.0 - 2.0 * vt)) * 0.88;

        if self.state.aspect_lock_changed {
            self.state.aspect_lock_changed = false;
            let (vw, vh) = (
                self.state.snapshot.video_width,
                self.state.snapshot.video_height,
            );
            if self.state.settings.lock_aspect_ratio && vw > 0 && vh > 0 {
                platform::set_locked_aspect_ratio(Some(vw as f64 / vh as f64));
                if self.state.is_video_view_active()
                    && !self.state.is_maximized
                    && !self.state.is_fullscreen
                    && let Some(target) = platform::video_crop_size(&rt.window, vw, vh)
                {
                    self.resize_anim = platform::ResizeAnim::begin(&rt.window, target);
                }
            } else {
                platform::set_locked_aspect_ratio(None);
                // A sound file ends picture-in-picture, and the window still has to grow back.
                if self.pip_exit_saved.is_none() {
                    self.resize_anim = None;
                }
            }
        }

        if self.state.snapshot.path.is_none() && !self.state.loading_from_landing {
            self.user_resized_window = false;
        }

        if let Some(zoom) = self.pending_window_zoom.take() {
            let (vw, vh) = (
                self.state.snapshot.video_width,
                self.state.snapshot.video_height,
            );
            if self.state.is_video_view_active() && !self.state.is_audio_only() && vw > 0 && vh > 0
            {
                self.user_resized_window = true;
                if platform::is_fullscreen(&rt.window) {
                    // Match MPC-HC: exit fullscreen directly into the chosen zoom size behind
                    // the veil fade so there is no intermediate restore frame.
                    self.zoom_after_fs_exit = Some(zoom);
                    self.resize_anim = None;
                    if self.fs_phase == FsPhase::Idle {
                        self.fs_phase = FsPhase::FadeIn { entering: false };
                    }
                } else if let Some(target) = platform::video_zoom_size(&rt.window, vw, vh, zoom) {
                    let target_px = (target.width as i32, target.height as i32);
                    let already_targeting = self
                        .resize_anim
                        .as_ref()
                        .is_some_and(|a| a.target_px() == target_px);
                    let cur = rt.window.inner_size();
                    let already_there = self.resize_anim.is_none()
                        && !self.state.is_maximized
                        && cur.width.abs_diff(target.width) <= 1
                        && cur.height.abs_diff(target.height) <= 1;
                    if !already_targeting && !already_there {
                        if self.state.is_maximized {
                            #[cfg(not(target_os = "macos"))]
                            rt.window.set_maximized(false);
                            self.maximized_dirty = true;
                        }
                        self.resize_anim = platform::ResizeAnim::begin(&rt.window, target);
                    }
                }
            }
        }
        // On macOS, wrap the window frame step + OpenGL update + blit + glFinish + swap inside
        // one CATransaction so the window frame and OpenGL surface commit on the same refresh.
        let mut animating_step = false;
        #[cfg(target_os = "macos")]
        let _ca_tx = if self.resize_anim.as_ref().is_some_and(|a| a.started()) {
            Some(platform::macos::begin_resize_transaction())
        } else {
            None
        };
        // The first animation frame only renders the video at the target size (mpv rebuilds
        // its scalers on an output-size change, a one-off ~40 ms); the clock starts after it.
        if let Some(anim) = &mut self.resize_anim {
            if !anim.started() {
                let backend = self.state.backend.as_ref();
                let picture = backend.is_some_and(|b| b.has_picture())
                    && self.state.is_video_view_active()
                    && !self.state.is_audio_only();
                if !picture
                    || (rt.video_fbo.valid
                        && (rt.video_fbo.width, rt.video_fbo.height) == anim.target_px())
                {
                    anim.start();
                }
            } else {
                animating_step = true;
                if anim.step(&rt.window) {
                    self.resize_anim = None;
                    self.maximized_dirty = true;
                    if self.pip_dwm_disabled {
                        platform::set_dwm_transitions_disabled(&rt.window, false);
                        self.pip_dwm_disabled = false;
                    }
                    if let Some(saved) = self.pip_exit_saved.take() {
                        if saved.maximized && !saved.fullscreen {
                            platform::set_dwm_transitions_disabled(&rt.window, true);
                            #[cfg(windows)]
                            platform::sync_win_maximized(&rt.window, true);
                            #[cfg(not(windows))]
                            rt.window.set_maximized(true);
                            platform::set_dwm_transitions_disabled(&rt.window, false);
                        }
                        if saved.fullscreen {
                            self.state.req_toggle_fullscreen = true;
                        }
                    }
                }
            }
        }

        // While minimized, a new picture would be taken without being drawn.
        let phys = rt.window.inner_size();
        if phys.width == 0 || phys.height == 0 {
            return;
        }
        // The first picture of a file and the window of its shape show up together.
        let (lock, open_size) = (
            self.state.settings.lock_aspect_ratio,
            self.state.settings.default_video_size,
        );
        let mut fit = |(vw, vh)| {
            if compact {
                return false;
            }
            self.resize_anim = None;
            if self.user_resized_window {
                platform::fit_window_to_video_aspect(&rt.window, vw, vh, lock)
            } else {
                platform::apply_open_video_size(&rt.window, vw, vh, lock, open_size)
            }
        };
        let mut mpv_updated = false;
        if self.state.snapshot.path.is_some()
            && let Some(backend) = &self.state.backend
        {
            mpv_updated = backend.check_update();
            if (self.state.loading_from_landing || self.state.switching_video)
                && (backend.has_picture() || self.state.is_audio_only())
            {
                self.state.show_first_picture(&mut fit);
            }
        }
        if let Some(dims) = self.state.pending_aspect_fit.take() {
            fit(dims);
        }

        let phys = rt.window.inner_size();
        // Keep OpenGL swapchain surface strictly synced to actual physical pixels (guards maximize/FS transitions!)
        if self.surface_size != (phys.width, phys.height)
            && let (Some(nw), Some(nh)) =
                (NonZeroU32::new(phys.width), NonZeroU32::new(phys.height))
        {
            rt.context.resize(nw, nh);
            self.surface_size = (phys.width, phys.height);
        }
        let w = phys.width as i32;
        let h = phys.height as i32;

        #[cfg(target_os = "macos")]
        {
            let want =
                platform::locked_aspect_ratio().filter(|_| self.state.is_video_view_active());
            if want != self.applied_aspect {
                self.applied_aspect = want;
                platform::macos::set_aspect_ratio(&rt.window, want);
            }
            let a = if self.state.is_video_view_active() {
                (self.state.hud_alpha as f64).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if (a - self.traffic_alpha).abs() > 0.004 {
                self.traffic_alpha = a;
                platform::macos::set_traffic_lights_alpha(&rt.window, a);
            }
        }

        if self.maximized_dirty && self.resize_anim.is_none() {
            self.maximized_dirty = false;
            self.state.is_maximized = rt.window.is_maximized();
        }
        self.state.is_fullscreen = platform::is_fullscreen(&rt.window);

        // 1. Render libmpv into our cached offscreen VideoFbo ONLY when mpv has a fresh frame
        //    (or after resize). While `loading_from_landing` is true, mpv still decodes into FBO
        //    so the landing menu stays crisp until the VERY FIRST real video frame is ready!
        let mut drew_video = false;
        if self.state.snapshot.path.is_some()
            && let Some(backend) = &self.state.backend
        {
            // While the window animates, mpv keeps rendering at the final size and the frame is
            // scaled into the window: re-rendering mpv at every intermediate size costs ~10 ms.
            let (rw, rh) = self
                .resize_anim
                .as_ref()
                .map(|a| {
                    if rt.video_fbo.valid {
                        a.fbo_px(rt.video_fbo.width, rt.video_fbo.height)
                    } else {
                        a.target_px()
                    }
                })
                .unwrap_or((w, h));
            let file = backend.files_opened();
            if rt.core != backend.playing_core() {
                rt.core = backend.playing_core();
                if rt.next_fbo.valid && backend.has_picture() {
                    std::mem::swap(&mut rt.video_fbo, &mut rt.next_fbo);
                    rt.file = file;
                }
                rt.next_fbo.valid = false;
            }
            // The size of the first picture may become known only once that is taken.
            let opening = self.state.loading_from_landing || self.state.switching_video;
            let ready = backend.has_picture() && !opening;
            if self.state.is_audio_only() {
                rt.video_fbo.valid = false;
                if mpv_updated {
                    backend.skip_picture();
                }
            } else if ready || (!rt.video_fbo.valid && self.state.loading_from_landing) {
                let resized = rt.video_fbo.ensure_size(&rt.gl, rw, rh);
                if mpv_updated || resized || rt.file != file || !rt.video_fbo.valid {
                    unsafe {
                        rt.gl.disable(glow::SCISSOR_TEST);
                        rt.gl.disable(glow::BLEND);
                    }
                    backend.render_to_fbo(rt.video_fbo.raw_id(), rw, rh);
                    rt.video_fbo.valid = true;
                    drew_video = true;
                }
                if ready {
                    rt.file = file;
                }
            } else if mpv_updated {
                // Until then the picture of the last file stays. This may even be of an older
                // one, but if it is the first one it can still be drawn later.
                backend.skip_picture();
            }
        }

        // The player may just have caught up with the picture standing in for its own.
        self.state.poll_stills();

        if self.state.is_video_view_active() && !self.state.is_audio_only() && rt.video_fbo.valid {
            unsafe {
                rt.gl.disable(glow::SCISSOR_TEST);
                rt.gl.disable(glow::BLEND);
                rt.gl.viewport(0, 0, w, h);
            }
            self.stills
                .shown(&self.state)
                .unwrap_or(&rt.video_fbo)
                .blit_to_default(&rt.gl, w, h);
        } else {
            if self.state.snapshot.path.is_none() {
                rt.video_fbo.valid = false;
            }
            unsafe {
                rt.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                rt.gl.disable(glow::SCISSOR_TEST);
                rt.gl.disable(glow::BLEND);
                rt.gl.viewport(0, 0, w, h);
                rt.gl.clear_color(0.071, 0.075, 0.086, 1.0);
                rt.gl.clear(glow::COLOR_BUFFER_BIT);
            }
        }

        // 2. Run egui HUD pass cleanly over FBO 0
        let raw_input = rt.egui_state.take_egui_input(&rt.window);
        let mut ui_out = ui::UiOutput {
            pointer_over_controls: false,
            keep_hud: false,
            pointer_in_left_edge: false,
            pointer_in_right_edge: false,
            video_clicked: false,
            video_double_clicked: false,
            video_right_clicked: None,
            start_window_drag: false,
        };
        let full_output = rt.egui_ctx.run(raw_input, |ctx| {
            // A second pass, laid out again, sees none of the first one's clicks.
            ui_out = ui::draw_ui(ctx, &mut self.state).after(&ui_out);
            if let Some(text) = self.state.req_copy_diagnostics.take() {
                ctx.copy_text(text);
            }
        });

        let desired_min = if compact || self.pip_exit_saved.is_some() || self.resize_anim.is_some()
        {
            (240u32, 135u32)
        } else if !self.state.is_video_view_active() && !self.state.direct_launch_loading {
            (
                540u32,
                ui::landing_min_height(self.state.recent_files.len()),
            )
        } else if self.state.is_audio_only() {
            (480u32, 340u32)
        } else {
            (480u32, 270u32)
        };
        if desired_min != self.last_min_inner_size {
            self.last_min_inner_size = desired_min;
            rt.window.set_min_inner_size(Some(LogicalSize::new(
                desired_min.0 as f64,
                desired_min.1 as f64,
            )));
        }

        self.state.update_fades(
            dt,
            ui_out.keep_hud,
            ui_out.pointer_in_left_edge,
            ui_out.pointer_in_right_edge,
        );

        if let Some(pos) = ui_out.video_right_clicked {
            if !self.state.settings_open && !self.state.save_sheet_open {
                self.state.open_context_menu(pos);
            }
        } else if ui_out.video_double_clicked {
            self.state.req_toggle_fullscreen = true;
        } else if ui_out.video_clicked {
            if self.state.settings.preferences.click_pause
                && !self.state.settings_open
                && self.state.active_popover == ActivePopover::None
                && !self.state.delete_confirm_open
            {
                self.state.toggle_play_pause()
            } else {
                self.state.toggle_ui_visibility();
            }
        }
        if ui_out.start_window_drag {
            self.state.req_drag_window = true;
        }

        self.egui_repaint_after = full_output
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);

        rt.egui_state
            .handle_platform_output(&rt.window, full_output.platform_output);

        let clipped_primitives = rt
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        rt.egui_painter.paint_and_update_textures(
            [phys.width, phys.height],
            full_output.pixels_per_point,
            &clipped_primitives,
            &full_output.textures_delta,
        );

        if animating_step {
            unsafe {
                rt.gl.finish();
            }
        }
        let drawn = Instant::now();
        rt.context.swap();
        let shown = Instant::now();
        #[cfg(target_os = "macos")]
        drop(_ca_tx);
        if drew_video && let Some(backend) = &self.state.backend {
            backend.report_swap();
        }
        self.open_ahead();
        if self.resize_anim.is_none() {
            // Decode instead of waiting for the display with the next frame.
            let spare = (self.display_wait * 3 / 4).min(Duration::from_millis(10));
            self.tick_stills(shown + spare);
            self.display_wait = shown - drawn + shown.elapsed().min(spare);
        }
        let Some(rt) = self.gl_rt.as_mut() else {
            return;
        };

        let should_hide_cursor = self.state.is_fullscreen
            && self.state.hud_alpha < 0.02
            && self.state.last_pointer_move.elapsed() >= state::HUD_HOLD
            && !ui_out.pointer_over_controls;
        if should_hide_cursor != self.cursor_hidden {
            rt.window.set_cursor_visible(!should_hide_cursor);
            self.cursor_hidden = should_hide_cursor;
        }

        if self.state.req_drag_window {
            self.state.req_drag_window = false;
            self.resize_anim = None;
            let _ = rt.window.drag_window();
        }
        if self.state.req_minimize {
            self.state.req_minimize = false;
            rt.window.set_minimized(true);
        }
        if self.state.req_toggle_maximize {
            self.state.req_toggle_maximize = false;
            let was_max = self.state.is_maximized;
            rt.window.set_maximized(!was_max);
            self.maximized_dirty = true;
            if was_max
                && self.state.snapshot.video_width > 0
                && self.state.snapshot.video_height > 0
            {
                platform::fit_window_to_video_aspect(
                    &rt.window,
                    self.state.snapshot.video_width,
                    self.state.snapshot.video_height,
                    self.state.settings.lock_aspect_ratio,
                );
            }
        }
        // If fullscreen toggle was requested during this frame's UI pass, kick off redraw immediately
        if self.state.req_toggle_fullscreen {
            rt.window.request_redraw();
        }
    }

    /// Have the file next to the open one ready.
    fn open_ahead(&mut self) {
        let Some(rt) = &mut self.gl_rt else {
            return;
        };
        let another = self.state.open_ahead(|backend| {
            let proxy = self.proxy.clone();
            backend.add_core_with_gl_render(
                gl_resolver(&rt.context),
                move || {
                    let _ = proxy.send_event(UserEvent::MpvFrameReady);
                },
                native_display(&rt.window),
            )
        });
        if another {
            rt.next_fbo.valid = false;
        }
        if let Some(backend) = &self.state.backend
            && backend.check_prepared()
        {
            let (w, h) = (rt.video_fbo.width, rt.video_fbo.height);
            rt.next_fbo.ensure_size(&rt.gl, w, h);
            backend.render_prepared(rt.next_fbo.raw_id(), w, h);
            rt.next_fbo.valid = true;
        }
    }

    /// Decode the pictures around the playhead ahead of time. Returns by `until`.
    fn tick_stills(&mut self, until: Instant) {
        let Some(rt) = &self.gl_rt else {
            return;
        };
        if !rt.video_fbo.valid {
            return;
        }
        let size = (rt.video_fbo.width, rt.video_fbo.height);
        let library = self.state.tools.libmpv.clone();
        let proxy = &self.proxy;
        let player = || {
            let proxy = proxy.clone();
            playback_mpv::FrameSource::new(
                &library.ok_or("libmpv is missing")?,
                playback_mpv::Canvas::OpenGl {
                    resolver: Box::new(gl_resolver(&rt.context)),
                    display: native_display(&rt.window),
                },
                move || {
                    let _ = proxy.send_event(UserEvent::StillReady);
                },
            )
        };
        if self
            .stills
            .tick(&rt.gl, &mut self.state, size, until, player)
        {
            rt.window.request_redraw();
        }
    }

    /// True while the OS isn't drawing the window (minimized or occluded).
    fn window_hidden(&self) -> bool {
        self.occluded
            || self
                .gl_rt
                .as_ref()
                .is_some_and(|rt| rt.window.is_minimized() == Some(true))
    }

    /// Record the current non-fullscreen window placement and debounce saving it to disk.
    fn capture_and_schedule_placement(&mut self) {
        if self.normal_window.is_some()
            || self.pip_exit_saved.is_some()
            || !self.window_revealed
            || self.state.is_fullscreen
            || self.fs_phase != FsPhase::Idle
        {
            return;
        }
        if let Some(rt) = &self.gl_rt
            && let Some(p) =
                platform::capture_window_placement(&rt.window, self.last_window_placement)
        {
            self.last_window_placement = Some(p);
        }
        self.placement_save_at = Some(Instant::now() + Duration::from_millis(500));
    }

    /// Persist the latest non-fullscreen window placement (SQLite on Windows/Linux;
    /// AppKit `UserDefaults` on macOS).
    fn flush_window_placement(&mut self, refresh: bool) {
        self.placement_save_at = None;
        if refresh
            && self.normal_window.is_none()
            && self.pip_exit_saved.is_none()
            && self.window_revealed
            && !self.state.is_fullscreen
            && self.fs_phase == FsPhase::Idle
            && let Some(rt) = &self.gl_rt
        {
            #[cfg(target_os = "macos")]
            platform::macos::save_window_frame(&rt.window);
            if let Some(p) =
                platform::capture_window_placement(&rt.window, self.last_window_placement)
            {
                self.last_window_placement = Some(p);
            }
        }
        if let Some(p) = self.last_window_placement
            && self.last_persisted_placement != Some(p)
        {
            self.state.persist.save_window_placement(p);
            self.last_persisted_placement = Some(p);
        }
    }

    fn shutdown(&mut self) {
        self.flush_window_placement(true);
        // Gone at once, for the eye and the ear. The rest may take a while.
        if let Some(rt) = &self.gl_rt {
            rt.window.set_visible(false);
        }
        self.state.send_cmd(PlaybackCommand::Pause);
        self.listening.stop();
        self.transport = Default::default();
        self.state.stop_exports();
        self.state.previews.reset();
        self.state.save_current_state_before_switch();
        // The resume position and settings must reach the disk before the process exits.
        self.state.persist.flush(Duration::from_secs(3));
        // Taking apart mpv, its decoders and the graphics driver piece by piece takes 300 ms, and
        // 500 on macOS. A vide started meanwhile has to wait. The system frees all of it with the
        // process. Not on Linux, where text copied from vide is passed on at the very end.
        #[cfg(any(windows, target_os = "macos"))]
        platform::end_process();
        if let Some(backend) = &self.state.backend {
            backend.destroy_gl_render();
        }
        if let Some(mut rt) = self.gl_rt.take() {
            self.stills.destroy(&rt.gl);
            rt.video_fbo.destroy(&rt.gl);
            rt.next_fbo.destroy(&rt.gl);
            rt.egui_painter.destroy();
        }
        #[cfg(target_os = "macos")]
        platform::macos::reply_terminate();
    }
}

impl ApplicationHandler<UserEvent> for VideApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gl_rt.is_none() {
            self.init_window_and_gl(event_loop);
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ExternalOpen(paths) => {
                if !paths.is_empty() {
                    self.state.open_paths(paths);
                }
                if let Some(rt) = &self.gl_rt {
                    platform::bring_to_foreground(&rt.window);
                    rt.window.request_redraw();
                }
            }
            UserEvent::Media(event) => {
                if let Some(rt) = &self.gl_rt {
                    self.transport.handle(event, &mut self.state, &rt.window)
                }
            }
            UserEvent::MpvFrameReady => {
                // Immediately dispatch any coalesced scrub seek at <1 ms latency (outside mpv callback!)
                if let Some(b) = &self.state.backend {
                    b.flush_pending_seek();
                }
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            UserEvent::StillReady => self.tick_stills(Instant::now()),
            UserEvent::QuitRequested => {
                self.state.req_close = true;
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            UserEvent::BgWake => {
                if self.window_hidden() {
                    // No redraw will come: handle end of file, errors and finished background
                    // work (index, export) now.
                    self.state.poll();
                }
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::CursorMoved { position, .. } = &event
            && let Some(rt) = &self.gl_rt
        {
            let scale = rt.window.scale_factor() as f32;
            let logical = egui::pos2(position.x as f32 / scale, position.y as f32 / scale);
            self.state.on_pointer_moved(logical);
            if self.state.snapshot.path.is_some() {
                rt.window.request_redraw();
            }

            if !platform::NATIVE_DECORATIONS
                && !self.state.is_fullscreen
                && !self.state.is_maximized
            {
                let sz = rt.window.inner_size();
                let logical_sz = egui::vec2(sz.width as f32 / scale, sz.height as f32 / scale);
                let prev_dir = self.pending_resize_dir;
                self.pending_resize_dir =
                    platform::hit_test_resize_border(logical, logical_sz, 6.0);
                if let Some(dir) = self.pending_resize_dir {
                    rt.window.set_cursor(platform::resize_cursor(dir));
                } else if prev_dir.is_some() {
                    rt.window.set_cursor(CursorIcon::Default);
                }
            } else {
                self.pending_resize_dir = None;
            }
        }

        if let WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
            ..
        } = &event
            && let Some(dir) = self.pending_resize_dir
            && let Some(rt) = &self.gl_rt
        {
            self.resize_anim = None;
            if self.state.is_video_view_active() {
                self.user_resized_window = true;
            }
            let _ = rt.window.drag_resize_window(dir);
            return;
        }

        let mut consumed_by_egui = false;
        if let Some(rt) = self.gl_rt.as_mut() {
            let resp = rt.egui_state.on_window_event(&rt.window, &event);
            consumed_by_egui = resp.consumed;
            // egui-winit answers `repaint: true` to RedrawRequested itself; honouring that turns
            // every frame into a request for the next one and the window never goes idle.
            if resp.repaint && !matches!(event, WindowEvent::RedrawRequested) {
                rt.window.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                self.shutdown();
                event_loop.exit();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.maximized_dirty = true;
                self.capture_and_schedule_placement();
            }
            WindowEvent::Moved(_) => {
                self.capture_and_schedule_placement();
            }
            WindowEvent::Resized(new_size) => {
                // Only a real size change can flip the zoomed state. (winit's macOS `is_maximized`
                // itself emits a same-size Resized; re-querying on that would loop every frame.)
                if (new_size.width, new_size.height) != self.surface_size {
                    self.maximized_dirty = true;
                    if platform::NATIVE_DECORATIONS
                        && !self.in_render_frame
                        && self.resize_anim.is_none()
                        && self.fs_phase == FsPhase::Idle
                        && self.state.is_video_view_active()
                        && !self.state.is_fullscreen
                        && !self.state.is_maximized
                        // Linux applies vide's own resize/maximize requests asynchronously
                        // (placement restore, open-size preset, aspect fit); those aren't
                        // the user resizing the window.
                        && !platform::is_programmatic_resize((new_size.width, new_size.height))
                    {
                        self.user_resized_window = true;
                    }
                    #[cfg(all(unix, not(target_os = "macos")))]
                    {
                        self.aspect_snap_at = Some(Instant::now() + Duration::from_millis(120));
                    }
                }
                if let Some(rt) = self.gl_rt.as_mut()
                    && let (Some(w), Some(h)) = (
                        NonZeroU32::new(new_size.width),
                        NonZeroU32::new(new_size.height),
                    )
                {
                    rt.context.resize(w, h);
                    self.surface_size = (new_size.width, new_size.height);
                    if !self.in_render_frame {
                        rt.window.request_redraw();
                    }
                }
                self.capture_and_schedule_placement();
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                if !occluded && let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                self.space_key = None;
                self.state.release_space(false);
                self.modifiers = ModifiersState::empty();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Released
                    && self
                        .space_key
                        .is_some_and(|k| event.physical_key == PhysicalKey::Code(k)) =>
            {
                self.space_key = None;
                self.state.release_space(true);
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw()
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Back | MouseButton::Forward,
                ..
            } if !self.state.save_sheet_open
                && !self.state.settings_open
                && !self.state.delete_confirm_open =>
            {
                if matches!(
                    event,
                    WindowEvent::MouseInput {
                        button: MouseButton::Back,
                        ..
                    }
                ) {
                    self.state.navigate_prev()
                } else {
                    self.state.navigate_next()
                }
            }
            WindowEvent::Focused(true) => {
                let _ = self.state.folder.refresh_on_focus();
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
            }
            WindowEvent::KeyboardInput { event: key_ev, .. }
                if key_ev.state == ElementState::Pressed =>
            {
                self.handle_keyboard(key_ev.logical_key, key_ev.physical_key, key_ev.repeat);
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.state.active_popover != ActivePopover::Info
                    && self.state.active_popover != ActivePopover::ContextMenu
                    && !self.state.save_sheet_open
                    && !self.state.settings_open
                    && self.state.settings_alpha <= 0.01
                    && (!consumed_by_egui
                        || (self.state.trim_mode
                            && self.state.active_popover == ActivePopover::None)) =>
            {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        if y == 0. && (self.modifiers.shift_key() || self.state.trim_mode) {
                            x as f64
                        } else {
                            y as f64
                        }
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        if p.y == 0. && (self.modifiers.shift_key() || self.state.trim_mode) {
                            p.x / 40.
                        } else {
                            p.y / 40.0
                        }
                    }
                };
                if dy.abs() > 0.01 {
                    if self.state.trim_mode {
                        let cursor = self
                            .gl_rt
                            .as_ref()
                            .and_then(|r| {
                                r.egui_ctx.data(|d| {
                                    d.get_temp::<egui::Rect>(egui::Id::new("osc_bar_rect"))
                                })
                            })
                            .zip(self.state.last_pointer_pos)
                            .map_or(0.5, |(bar, p)| {
                                ((p.x - bar.left() - 18.) / (bar.width() - 36.)).clamp(0., 1.)
                            });
                        if self.modifiers.control_key() || self.modifiers.super_key() {
                            self.state
                                .zoom_timeline(cursor, 1.25f32.powf(-dy as f32), 0.)
                        } else {
                            self.state.zoom_timeline(cursor, 1., -0.1 * dy as f32)
                        }
                    } else if self.state.settings.preferences.scroll_seek {
                        let delta_secs = dy * self.state.settings.skip_interval_secs as f64;
                        self.state.send_cmd(PlaybackCommand::SeekRelative {
                            delta_secs,
                            mode: SeekMode::Accurate,
                        });
                    } else {
                        self.state.adjust_volume(dy * 5.0);
                    }
                    if let Some(rt) = &self.gl_rt {
                        rt.window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.pending_resize_dir = None;
                self.state.on_pointer_left();
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            WindowEvent::HoveredFile(path) => {
                self.state.on_file_hover(&path);
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            WindowEvent::HoveredFileCancelled => {
                self.state.drag_hover_kind = None;
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.state.drag_hover_kind = None;
                self.dropped_batch.push(path);
                self.last_drop_time = Some(Instant::now());
                if let Some(rt) = &self.gl_rt {
                    rt.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
                if self.state.req_close {
                    self.shutdown();
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.req_close {
            self.shutdown();
            event_loop.exit();
            return;
        }
        let mut placement_wait: Option<Duration> = None;
        if let Some(at) = self.placement_save_at {
            let now = Instant::now();
            if now >= at {
                self.flush_window_placement(true);
            } else {
                placement_wait = Some(at.saturating_duration_since(now));
            }
        }
        let Some(rt) = &self.gl_rt else {
            return;
        };

        // Determine the shortest requested wait interval from app animations, egui transitions,
        // drag-drop batching, or active playback — sleeping completely (`Wait`) when idle!
        let mut wait_dur: Option<Duration> = if self.fs_phase != FsPhase::Idle
            || self.state.req_toggle_fullscreen
            || self.state.aspect_lock_changed
            || self.pending_window_zoom.is_some()
            || self.resize_anim.is_some()
        {
            Some(Duration::from_millis(8))
        } else {
            match self.state.repaint_hint() {
                RepaintHint::HighRefresh => Some(Duration::from_millis(8)),
                RepaintHint::Timed(d) => Some(d),
                RepaintHint::Idle => None,
            }
        };

        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(at) = self.aspect_snap_at {
            if Instant::now() >= at {
                self.aspect_snap_at = None;
                if self.state.is_video_view_active()
                    && !self.state.is_maximized
                    && !self.state.is_fullscreen
                    && self.resize_anim.is_none()
                    && let Some(ratio) = platform::locked_aspect_ratio()
                {
                    let sz = rt.window.inner_size();
                    let scale = rt.window.scale_factor();
                    let min_h = (270.0 * scale).max(480.0 * scale / ratio);
                    let h = (sz.width as f64 / ratio).max(min_h).round() as u32;
                    let w = (h as f64 * ratio).round() as u32;
                    let target = platform::limit_to_screen(&rt.window, w, h);
                    if sz.width.abs_diff(target.width) > 1 || sz.height.abs_diff(target.height) > 1
                    {
                        let _ = rt.window.request_inner_size(target);
                    }
                }
            } else {
                let d = at.saturating_duration_since(Instant::now());
                wait_dur = Some(wait_dur.map_or(d, |cur| cur.min(d)));
            }
        }

        if self.state.settings.preferences.pause_minimized
            && self.state.snapshot.state == PlaybackState::Playing
            && rt.window.is_minimized() == Some(true)
        {
            self.state.send_cmd(PlaybackCommand::Pause);
        }
        // A minimized window may never receive a redraw. Base its deadlines
        // on the current clock so a stale animation can't keep waking the loop.
        if self.window_hidden() && self.window_revealed && self.dropped_batch.is_empty() {
            if let Some(backend) = &self.state.backend {
                backend.unprepare();
            }
            self.state.poll();
            self.transport.sync(&self.state, &rt.window, &self.proxy);
            let now = Instant::now();
            let mut wake = placement_wait;
            if self.state.snapshot.state == PlaybackState::Playing {
                let cadence = if self.state.trim_mode {
                    Duration::from_millis(16)
                } else {
                    Duration::from_secs(1)
                };
                wake = Some(wake.map_or(cadence, |d| d.min(cadence)));
            }
            if let Some(at) = self.state.player.sleep {
                let remaining = at.saturating_duration_since(now);
                wake = Some(wake.map_or(remaining, |d| d.min(remaining)));
            }
            self.frames_continuous = false;
            event_loop.set_control_flow(
                wake.map_or(ControlFlow::Wait, |d| ControlFlow::WaitUntil(now + d)),
            );
            return;
        }

        if let Some(d) = placement_wait {
            wait_dur = Some(wait_dur.map_or(d, |cur| cur.min(d)));
        }

        if !self.dropped_batch.is_empty() {
            let d = Duration::from_millis(20);
            wait_dur = Some(wait_dur.map_or(d, |cur| cur.min(d)));
        }

        if let Some(at) = self.stills.deadline() {
            let d = at.saturating_duration_since(Instant::now());
            wait_dur = Some(wait_dur.map_or(d, |cur| cur.min(d)));
        }

        if self.egui_repaint_after < Duration::from_secs(3600) {
            let d = self.egui_repaint_after.max(Duration::from_millis(8));
            wait_dur = Some(wait_dur.map_or(d, |cur| cur.min(d)));
        }

        self.frames_continuous = wait_dur.is_some_and(|d| d <= Duration::from_millis(20));
        match wait_dur {
            Some(dur) => {
                let elapsed = self.last_frame_time.elapsed();
                if elapsed >= dur {
                    rt.window.request_redraw();
                } else {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(self.last_frame_time + dur));
                }
            }
            None => {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.shutdown();
    }
}

/// Finds OpenGL's functions for mpv.
fn gl_resolver(context: &gl::Context) -> impl Fn(&str) -> *const c_void + Send + Sync + use<> {
    let address = context.loader();
    move |name| CString::new(name).map_or(std::ptr::null(), |name| address(&name))
}

/// The X11 / Wayland display the GL context runs on, for mpv's VA-API interop.
fn native_display(window: &Window) -> Option<playback_mpv::NativeDisplay> {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    match window.display_handle().ok()?.as_raw() {
        RawDisplayHandle::Xlib(h) => h
            .display
            .map(|d| playback_mpv::NativeDisplay::X11(d.as_ptr())),
        RawDisplayHandle::Wayland(h) => {
            Some(playback_mpv::NativeDisplay::Wayland(h.display.as_ptr()))
        }
        _ => None,
    }
}

fn main() {
    crashlog::init();

    let initial_paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();

    // Single-instance handoff: if `vide` is already running, forward the opened file(s)
    // to the existing window (replacing the current video) and exit immediately.
    let listener = match single_instance::startup(&initial_paths) {
        single_instance::Startup::Forwarded => return,
        single_instance::Startup::Primary(listener) => listener,
    };

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .unwrap_or_else(|e| {
            crashlog::fatal(format!("Could not connect to the window system: {e}"))
        });
    let driver = gl::Driver::load();
    let first_size = match &initial_paths[..] {
        [file] => {
            let file = file.clone();
            Some(std::thread::spawn(move || {
                media_index::mp4::display_size(&file)
            }))
        }
        _ => None,
    };
    let proxy = event_loop.create_proxy();

    let ipc_proxy = proxy.clone();
    let listening = listener.start(move |paths| {
        let _ = ipc_proxy.send_event(UserEvent::ExternalOpen(paths));
    });

    #[cfg(target_os = "macos")]
    {
        let open_proxy = proxy.clone();
        let quit_proxy = proxy.clone();
        platform::macos::install_app_delegate(
            Box::new(move |paths| {
                let _ = open_proxy.send_event(UserEvent::ExternalOpen(paths));
            }),
            Box::new(move || {
                let _ = quit_proxy.send_event(UserEvent::QuitRequested);
            }),
        );
    }

    let mut app = VideApp::new(proxy, listening, driver, initial_paths, first_size);
    let _ = event_loop.run_app(&mut app);
}
