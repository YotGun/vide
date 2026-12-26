/// The window with its OpenGL context.
#[cfg_attr(windows, path = "wgl.rs")]
#[cfg_attr(not(windows), path = "glutin.rs")]
pub mod gl;
#[cfg(target_os = "macos")]
pub mod macos;

use media_library::SavedWindowPlacement;
use std::path::Path;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicIsize};
use std::sync::atomic::{AtomicU64, Ordering};
use winit::dpi::PhysicalSize;
use winit::window::{CursorIcon, ResizeDirection, Window};

/// macOS and Linux use the system's own title bar and window buttons; Windows draws vide's.
pub const NATIVE_DECORATIONS: bool = cfg!(not(windows));

/// Locked aspect ratio (width / height) as f64 bits; 0.0 means unlocked.
static LOCKED_ASPECT_BITS: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
/// Set once OpenGL has drawn on the window.
#[cfg(windows)]
static DRAWN: AtomicBool = AtomicBool::new(false);

/// Linux: the latest resize vide itself requested (when, and the inner size if known).
/// X11/Wayland apply size, maximize, and fullscreen requests asynchronously, so they come back
/// as `Resized` events after the call returns; this tells those apart from a user's border drag.
#[cfg(all(unix, not(target_os = "macos")))]
type ProgrammaticResize = Option<(std::time::Instant, Option<(u32, u32)>)>;
#[cfg(all(unix, not(target_os = "macos")))]
static PROGRAMMATIC_RESIZE: std::sync::Mutex<ProgrammaticResize> = std::sync::Mutex::new(None);

/// Any `Resized` this soon after a programmatic request is attributed to it.
#[cfg(all(unix, not(target_os = "macos")))]
const PROGRAMMATIC_RESIZE_GRACE: std::time::Duration = std::time::Duration::from_millis(500);
/// A late `Resized` landing exactly on the requested size is still attributed to it.
#[cfg(all(unix, not(target_os = "macos")))]
const PROGRAMMATIC_RESIZE_EXACT: std::time::Duration = std::time::Duration::from_secs(2);

/// Record that vide just asked the window manager for a new window size (`Some`) or a
/// maximize/fullscreen change of unknown resulting size (`None`). No-op off Linux, where
/// such resizes are synchronous.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(unused_variables))]
pub fn note_programmatic_resize(size: Option<(u32, u32)>) {
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Ok(mut g) = PROGRAMMATIC_RESIZE.lock() {
        *g = Some((std::time::Instant::now(), size));
    }
}

/// Whether a `Resized` to `size` is the window manager applying a resize vide requested,
/// rather than the user dragging a window border. Always `false` off Linux.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(unused_variables))]
pub fn is_programmatic_resize(size: (u32, u32)) -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Ok(mut g) = PROGRAMMATIC_RESIZE.lock()
        && let Some((at, target)) = *g
    {
        let age = at.elapsed();
        let exact = target.is_some_and(|(w, h)| w.abs_diff(size.0) <= 1 && h.abs_diff(size.1) <= 1);
        if exact && age <= PROGRAMMATIC_RESIZE_EXACT {
            // The requested size has landed; only the short grace window remains.
            *g = Some((at, None));
            return true;
        }
        if age <= PROGRAMMATIC_RESIZE_GRACE {
            return true;
        }
        *g = None;
    }
    false
}

/// Set or clear the window's locked aspect ratio (width / height).
pub fn set_locked_aspect_ratio(ratio: Option<f64>) {
    let bits = ratio
        .filter(|r| r.is_finite() && *r > 0.1 && *r < 10.0)
        .unwrap_or(0.0)
        .to_bits();
    LOCKED_ASPECT_BITS.store(bits, Ordering::Release);
}

/// Currently locked aspect ratio (width / height), if any. (Windows enforces the lock inside
/// its `WM_SIZING` hook and never needs to read it back.)
#[cfg_attr(windows, allow(dead_code))]
pub fn locked_aspect_ratio() -> Option<f64> {
    let r = f64::from_bits(LOCKED_ASPECT_BITS.load(Ordering::Acquire));
    (r > 0.1).then_some(r)
}

/// Whether the window is in vide's borderless fullscreen.
///
/// macOS uses "simple" fullscreen (instant, same Space, menu bar and Dock hidden) so the
/// transition is vide's own veil fade exactly as on Windows, instead of the native
/// Spaces animation. winit reports that mode separately from `Window::fullscreen()`.
pub fn is_fullscreen(window: &Window) -> bool {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowExtMacOS;
        // The green traffic light still enters native (Spaces) fullscreen.
        window.simple_fullscreen() || window.fullscreen().is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.fullscreen().is_some()
    }
}

/// Enter or leave borderless fullscreen on the window's current monitor.
pub fn set_fullscreen(window: &Window, on: bool) {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowExtMacOS;
        if !on && window.fullscreen().is_some() {
            window.set_fullscreen(None);
        } else {
            let _ = window.set_simple_fullscreen(on);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        use winit::window::Fullscreen;
        note_programmatic_resize(None);
        window.set_fullscreen(on.then(|| Fullscreen::Borderless(window.current_monitor())));
    }
}

/// Window zoom presets (matching MPC-HC's `Alt+\``, `Alt+1`..`Alt+4`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowZoom {
    /// Scale relative to native video pixels (`0.25`, `0.5`, `1.0`, `2.0`).
    Percent(f64),
    /// Fit comfortably inside the current monitor's usable area.
    AutoFit,
}

impl WindowZoom {
    pub fn from_default_size(size: media_library::DefaultVideoSize) -> Self {
        match size {
            media_library::DefaultVideoSize::Half => Self::Percent(0.5),
            media_library::DefaultVideoSize::Native => Self::Percent(1.0),
            media_library::DefaultVideoSize::Double => Self::Percent(2.0),
            // `Last` never gets here: `apply_open_video_size` keeps the window's own size.
            media_library::DefaultVideoSize::AutoFit | media_library::DefaultVideoSize::Last => {
                Self::AutoFit
            }
        }
    }
}

/// Current monitor's usable work area `(x, y, width, height)` in physical pixels
/// (top-left origin, matching winit's `outer_position` / `monitor.position()`).
fn monitor_work_area(window: &Window) -> (f64, f64, f64, f64) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        };
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            if !hmon.is_null() {
                let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
                    let r = info.rcWork;
                    let w = (r.right - r.left).max(1) as f64;
                    let h = (r.bottom - r.top).max(1) as f64;
                    return (r.left as f64, r.top as f64, w, h);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some((w, h)) = macos::visible_screen_size_px(window) {
            let pos = window
                .current_monitor()
                .map(|m| m.position())
                .unwrap_or_default();
            return (pos.x as f64, pos.y as f64, w, h);
        }
    }
    if let Some(m) = window.current_monitor() {
        let p = m.position();
        let s = m.size();
        (
            p.x as f64,
            p.y as f64,
            s.width.max(1) as f64,
            s.height.max(1) as f64,
        )
    } else {
        (0.0, 0.0, 1920.0, 1080.0)
    }
}

/// Target outer top-left position that keeps the window centered on `(from_pos, from_outer)`
/// while clamping the new `to_outer` frame inside the work area `(wx, wy, ww, wh)`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn clamped_centered_origin(
    from_pos: (f64, f64),
    from_outer: (f64, f64),
    to_outer: (f64, f64),
    work: (f64, f64, f64, f64),
) -> (f64, f64) {
    let cx = from_pos.0 + from_outer.0 / 2.0;
    let cy = from_pos.1 + from_outer.1 / 2.0;
    let mut x = cx - to_outer.0 / 2.0;
    let mut y = cy - to_outer.1 / 2.0;
    let max_x = work.0 + (work.2 - to_outer.0).max(0.0);
    let max_y = work.1 + (work.3 - to_outer.1).max(0.0);
    x = x.clamp(work.0, max_x);
    y = y.clamp(work.1, max_y);
    (x, y)
}

/// Move and resize the window in a single atomic call on Windows (`SetWindowPos` with
/// `SWP_NOCOPYBITS` so DWM doesn't copy stale pixels from the old origin before OpenGL swaps).
/// On Linux falls back to winit's size + position requests.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn set_window_frame_atomic(
    window: &Window,
    pos: Option<(i32, i32)>,
    inner_w: u32,
    inner_h: u32,
    border: (f64, f64),
) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos,
        };
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            let ow = (inner_w as f64 + border.0).round().max(1.0) as i32;
            let oh = (inner_h as f64 + border.1).round().max(1.0) as i32;
            let (x, y, flags) = match pos {
                Some((x, y)) => (x, y, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS),
                None => (
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
                ),
            };
            unsafe {
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, ow, oh, flags);
            }
            return;
        }
    }
    let _ = border;
    note_programmatic_resize(Some((inner_w, inner_h)));
    let _ = window.request_inner_size(PhysicalSize::new(inner_w, inner_h));
    if let Some((x, y)) = pos {
        window.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
    }
}

/// Immediately resize the window to `target` (physical inner pixels), centered on its current
/// frame and clamped inside the current monitor's usable work area.
pub fn set_window_size_centered(window: &Window, target: PhysicalSize<u32>) {
    #[cfg(target_os = "macos")]
    {
        if !macos::set_centered_size(window, target.width, target.height) {
            let _ = window.request_inner_size(target);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let inner = window.inner_size();
        let outer = window.outer_size();
        let border = (
            outer.width.saturating_sub(inner.width) as f64,
            outer.height.saturating_sub(inner.height) as f64,
        );
        let next_pos = window.outer_position().ok().map(|p| {
            let work = monitor_work_area(window);
            let (x, y) = clamped_centered_origin(
                (p.x as f64, p.y as f64),
                (outer.width as f64, outer.height as f64),
                (
                    target.width as f64 + border.0,
                    target.height as f64 + border.1,
                ),
                work,
            );
            (x.round() as i32, y.round() as i32)
        });
        set_window_frame_atomic(window, next_pos, target.width, target.height, border);
    }
}

/// Resize the windowed app when a video opens according to the user's `default_video_size`
/// preset (`50%`, `100%`, `200%`, `AutoFit` or `Last`), and update the aspect-ratio drag lock.
/// Tells whether the window gets another size.
pub fn apply_open_video_size(
    window: &Window,
    video_w: u32,
    video_h: u32,
    lock: bool,
    default_size: media_library::DefaultVideoSize,
) -> bool {
    if default_size == media_library::DefaultVideoSize::Last {
        return fit_window_to_video_aspect(window, video_w, video_h, lock);
    }
    if video_w == 0 || video_h == 0 {
        set_locked_aspect_ratio(None);
        return false;
    }
    set_locked_aspect_ratio(lock.then_some(video_w as f64 / video_h as f64));

    if is_fullscreen(window) || window.is_maximized() {
        return false;
    }
    let zoom = WindowZoom::from_default_size(default_size);
    if let Some(target) = video_zoom_size(window, video_w, video_h, zoom) {
        let cur = window.inner_size();
        if cur.width.abs_diff(target.width) > 1 || cur.height.abs_diff(target.height) > 1 {
            set_window_size_centered(window, target);
            return true;
        }
    }
    false
}

/// Resize the windowed app to match the exact video aspect ratio (zero black bars),
/// keeping it comfortably within the current monitor bounds. With the lock setting off the
/// window is left exactly as the user sized it. Tells whether the window gets another size.
pub fn fit_window_to_video_aspect(window: &Window, video_w: u32, video_h: u32, lock: bool) -> bool {
    if video_w == 0 || video_h == 0 || !lock {
        set_locked_aspect_ratio(None);
        return false;
    }
    set_locked_aspect_ratio(Some(video_w as f64 / video_h as f64));

    if is_fullscreen(window) || window.is_maximized() {
        return false;
    }
    let target = video_fit_size(window, video_w, video_h);
    if let Some(target) = target {
        set_window_size_centered(window, target);
    }
    target.is_some()
}

/// If the HUD minimum and video aspect cannot both fit, allow letterboxing
/// instead of pushing the controls off the screen.
pub fn limit_to_screen(window: &Window, w: u32, h: u32) -> PhysicalSize<u32> {
    let (_, _, work_w, work_h) = monitor_work_area(window);
    PhysicalSize::new(w.min(work_w as u32), h.min(work_h as u32))
}

/// IINA's "remove black bars": crop the current inner size to the video aspect (the window
/// only ever shrinks, closing in on the video), respecting the 480x270 minimum.
pub fn video_crop_size(window: &Window, video_w: u32, video_h: u32) -> Option<PhysicalSize<u32>> {
    if video_w == 0 || video_h == 0 {
        return None;
    }
    let r = video_w as f64 / video_h as f64;
    let cur = window.inner_size();
    let (cw, ch) = (cur.width as f64, cur.height as f64);
    let (mut w, mut h) = if cw / ch > r {
        (ch * r, ch)
    } else {
        (cw, cw / r)
    };
    let scale = window.scale_factor().max(1.0);
    let (min_w, min_h) = (480.0 * scale, 270.0 * scale);
    if w < min_w {
        w = min_w;
        h = w / r;
    }
    if h < min_h {
        h = min_h;
        w = h * r;
    }
    let PhysicalSize {
        width: tw,
        height: th,
    } = limit_to_screen(window, w.round() as u32, h.round() as u32);
    (cur.width.abs_diff(tw) > 1 || cur.height.abs_diff(th) > 1).then(|| PhysicalSize::new(tw, th))
}

/// Pure calculation for `video_fit_size`: preserves the current window's visual area so
/// switching between portrait and landscape videos keeps a consistent footprint.
fn compute_fit_size(
    video_w: u32,
    video_h: u32,
    cur: (u32, u32),
    work_w: f64,
    work_h: f64,
    scale: f64,
) -> Option<PhysicalSize<u32>> {
    if video_w == 0 || video_h == 0 {
        return None;
    }
    let ratio = video_w as f64 / video_h as f64;

    let max_w = work_w;
    let max_h = work_h;
    let min_w_bound = 480.0 * scale;
    let min_h_bound = 270.0 * scale;

    // Preserve visual area (width * height) instead of width alone, so portrait -> landscape
    // doesn't inherit the portrait video's narrow width and collapse into a tiny strip.
    let min_area = (520.0 * scale) * (520.0 * scale / (16.0 / 9.0));
    let area = (cur.0 as f64 * cur.1 as f64).max(min_area);
    let mut target_w = (area * ratio).sqrt();
    let mut target_h = (area / ratio).sqrt();

    if target_h > max_h {
        target_h = max_h;
        target_w = target_h * ratio;
    }
    if target_w > max_w {
        target_w = max_w;
        target_h = target_w / ratio;
    }
    if target_w < min_w_bound {
        target_w = min_w_bound;
        target_h = target_w / ratio;
    }
    if target_h < min_h_bound {
        target_h = min_h_bound;
        target_w = target_h * ratio;
    }

    let tw = target_w.min(work_w).round().max(1.0) as u32;
    let th = target_h.min(work_h).round().max(1.0) as u32;
    (cur.0.abs_diff(tw) > 1 || cur.1.abs_diff(th) > 1).then(|| PhysicalSize::new(tw, th))
}

/// Inner size that fits the video aspect around the current window, or `None` if the window
/// already matches (within a pixel).
pub fn video_fit_size(window: &Window, video_w: u32, video_h: u32) -> Option<PhysicalSize<u32>> {
    let cur = window.inner_size();
    let scale = window.scale_factor().max(1.0);
    let (_, _, work_w, work_h) = monitor_work_area(window);
    compute_fit_size(
        video_w,
        video_h,
        (cur.width, cur.height),
        work_w,
        work_h,
        scale,
    )
}

/// Pure calculation for `video_zoom_size`: computes the target physical inner size for a
/// window zoom preset, clamped to the work area and the 480x270 logical HUD minimum.
fn compute_zoom_size(
    video_w: u32,
    video_h: u32,
    work_w: f64,
    work_h: f64,
    scale: f64,
    zoom: WindowZoom,
) -> Option<PhysicalSize<u32>> {
    if video_w == 0 || video_h == 0 {
        return None;
    }
    let ratio = video_w as f64 / video_h as f64;
    let min_w_bound = 480.0 * scale;
    let min_h_bound = 270.0 * scale;

    let (mut target_w, mut target_h) = match zoom {
        WindowZoom::Percent(factor) => (video_w as f64 * factor, video_h as f64 * factor),
        WindowZoom::AutoFit => {
            // Identical to MPC-HC's `GetZoomAutoFitScale()` (DEF_MIN_AUTOFIT_SCALE_FACTOR = 40%,
            // DEF_MAX_AUTOFIT_SCALE_FACTOR = 80% of the monitor work area): keep 100% native size
            // when it falls inside [40%, 80%], scale up to 40% if smaller, down to 80% if larger.
            let vw = video_w as f64;
            let vh = video_h as f64;
            let s_min = ((work_w * 0.40) / vw).min((work_h * 0.40) / vh);
            let s_max = ((work_w * 0.80) / vw).min((work_h * 0.80) / vh);
            let s = if s_min > 1.0 {
                s_min
            } else if s_max < 1.0 {
                s_max
            } else {
                1.0
            };
            (vw * s, vh * s)
        }
    };

    if target_h > work_h {
        target_h = work_h;
        target_w = target_h * ratio;
    }
    if target_w > work_w {
        target_w = work_w;
        target_h = target_w / ratio;
    }
    if target_w < min_w_bound {
        target_w = min_w_bound;
        target_h = target_w / ratio;
    }
    if target_h < min_h_bound {
        target_h = min_h_bound;
        target_w = target_h * ratio;
    }

    let tw = target_w.min(work_w).round().max(1.0) as u32;
    let th = target_h.min(work_h).round().max(1.0) as u32;
    Some(PhysicalSize::new(tw, th))
}

/// Target physical inner size for a `WindowZoom` preset on the window's current monitor.
pub fn video_zoom_size(
    window: &Window,
    video_w: u32,
    video_h: u32,
    zoom: WindowZoom,
) -> Option<PhysicalSize<u32>> {
    let scale = window.scale_factor().max(1.0);
    let (_, _, work_w, work_h) = monitor_work_area(window);
    compute_zoom_size(video_w, video_h, work_w, work_h, scale, zoom)
}

/// Usable monitor work area `(x, y, width, height)` in physical pixels for `window`.
pub fn work_area_rect(window: &Window) -> (i32, i32, u32, u32) {
    let (x, y, w, h) = monitor_work_area(window);
    (
        x.round() as i32,
        y.round() as i32,
        w.round().max(1.0) as u32,
        h.round().max(1.0) as u32,
    )
}

/// Animated resize of the window to a new inner size, keeping its center fixed (clamped to
/// the monitor work area) or gliding to an explicit outer position. Used uniformly on macOS,
/// Windows, and Linux for aspect-lock, window zoom presets, and PiP transitions so each step
/// runs atomically inside the VSync-locked render frame.
pub struct ResizeAnim {
    start: Option<std::time::Instant>,
    duration: std::time::Duration,
    target_px: (i32, i32),
    /// When shrinking (e.g. entering PiP), keep the existing higher-res FBO so the animation
    /// starts immediately on frame 0 without waiting for a scaler rebuild or blurring.
    keep_current_fbo: bool,
    /// Starting and final outer top-left position (Cocoa points on macOS, physical pixels
    /// elsewhere; absent on Wayland).
    pos: Option<((f64, f64), (f64, f64))>,
    /// Starting and final size (Cocoa points on macOS, physical inner pixels elsewhere).
    from: (f64, f64),
    to: (f64, f64),
    /// Outer minus inner size (title bar / frame), physical pixels; zero on macOS.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    border: (f64, f64),
}

impl ResizeAnim {
    pub const DURATION: std::time::Duration = std::time::Duration::from_millis(240);

    pub fn begin(window: &Window, target: PhysicalSize<u32>) -> Option<Self> {
        Self::begin_to(window, target, None, Self::DURATION)
    }

    pub fn begin_to(
        window: &Window,
        target: PhysicalSize<u32>,
        target_pos: Option<winit::dpi::PhysicalPosition<i32>>,
        duration: std::time::Duration,
    ) -> Option<Self> {
        let cur_inner = window.inner_size();
        let shrinking = target.width <= cur_inner.width && target.height <= cur_inner.height;
        #[cfg(target_os = "macos")]
        {
            let ((fx, fy, fw, fh), (tx, ty, tw, th)) =
                macos::resize_endpoints_to(window, target.width, target.height, target_pos)?;
            Some(Self {
                start: shrinking.then(std::time::Instant::now),
                duration,
                target_px: (target.width as i32, target.height as i32),
                keep_current_fbo: shrinking,
                pos: Some(((fx, fy), (tx, ty))),
                from: (fw, fh),
                to: (tw, th),
                border: (0.0, 0.0),
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let inner = cur_inner;
            let outer = window.outer_size();
            let border = (
                outer.width.saturating_sub(inner.width) as f64,
                outer.height.saturating_sub(inner.height) as f64,
            );
            // Wayland never reports a position; the window then resizes from its anchor.
            let pos = window.outer_position().ok().map(|p| {
                let from_pos = (p.x as f64, p.y as f64);
                let to_pos = if let Some(tp) = target_pos {
                    (tp.x as f64, tp.y as f64)
                } else {
                    let work = monitor_work_area(window);
                    clamped_centered_origin(
                        from_pos,
                        (outer.width as f64, outer.height as f64),
                        (
                            target.width as f64 + border.0,
                            target.height as f64 + border.1,
                        ),
                        work,
                    )
                };
                (from_pos, to_pos)
            });
            Some(Self {
                start: shrinking.then(std::time::Instant::now),
                duration,
                target_px: (target.width as i32, target.height as i32),
                keep_current_fbo: shrinking,
                pos,
                from: (inner.width as f64, inner.height as f64),
                to: (target.width as f64, target.height as f64),
                border,
            })
        }
    }

    /// Final inner size in physical pixels.
    pub fn target_px(&self) -> (i32, i32) {
        self.target_px
    }

    /// Recommended offscreen video FBO resolution while this animation runs.
    pub fn fbo_px(&self, cur_w: i32, cur_h: i32) -> (i32, i32) {
        if self.keep_current_fbo && cur_w > 0 && cur_h > 0 {
            (cur_w.max(self.target_px.0), cur_h.max(self.target_px.1))
        } else {
            self.target_px
        }
    }

    pub fn started(&self) -> bool {
        self.start.is_some()
    }

    /// Start the clock (the window has not moved before this).
    pub fn start(&mut self) {
        self.start = Some(std::time::Instant::now());
    }

    /// Apply the current frame of the animation. Returns `true` once it has finished.
    pub fn step(&self, window: &Window) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        let t = (start.elapsed().as_secs_f64() / self.duration.as_secs_f64().max(0.001)).min(1.0);
        // Same smoothstep curve as the app's HUD, popover and sheet transitions.
        let e = t * t * (3.0 - 2.0 * t);
        let w = self.from.0 + (self.to.0 - self.from.0) * e;
        let h = self.from.1 + (self.to.1 - self.from.1) * e;
        #[cfg(target_os = "macos")]
        {
            if let Some(((fx, fy), (tx, ty))) = self.pos {
                macos::set_frame(
                    window,
                    (fx + (tx - fx) * e).round(),
                    (fy + (ty - fy) * e).round(),
                    w.round().max(1.0),
                    h.round().max(1.0),
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let pos = self.pos.map(|((fx, fy), (tx, ty))| {
                (
                    (fx + (tx - fx) * e).round() as i32,
                    (fy + (ty - fy) * e).round() as i32,
                )
            });
            set_window_frame_atomic(
                window,
                pos,
                w.round().max(1.0) as u32,
                h.round().max(1.0) as u32,
                self.border,
            );
        }
        t >= 1.0
    }
}

/// Configure Windows DWM rounded corners, dark immersive frame, and `WM_SIZING` aspect-ratio lock.
pub fn configure_borderless_window(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
            DwmSetWindowAttribute,
        };
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWLP_WNDPROC, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, LoadImageW,
            SendMessageW, SetWindowLongPtrW, WM_SETICON,
        };

        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            unsafe {
                // Apply embedded vide.ico resource (#1 from winresource) to taskbar & Alt+Tab switcher
                let hinst = GetModuleHandleW(std::ptr::null());
                let res_id = std::ptr::without_provenance::<u16>(1);
                let big_icon =
                    LoadImageW(hinst, res_id, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED);
                if !big_icon.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big_icon as isize);
                }
                let small_icon = LoadImageW(hinst, res_id, IMAGE_ICON, 16, 16, LR_SHARED);
                if !small_icon.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small_icon as isize);
                }

                let dark: i32 = 1;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    (&dark as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
                // Sharp 90° architectural corners matching the ArtCraft UI language
                let pref = DWMWCP_DONOTROUND;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&pref as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );

                // Install WM_SIZING subclass once for native zero-jitter aspect-ratio lock
                if ORIG_WNDPROC.load(Ordering::Acquire) == 0 {
                    let prev = SetWindowLongPtrW(
                        hwnd,
                        GWLP_WNDPROC,
                        aspect_ratio_wndproc as *const () as isize,
                    );
                    ORIG_WNDPROC.store(prev, Ordering::Release);
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = window;
    }
}

#[cfg(windows)]
unsafe extern "system" fn aspect_ratio_wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, GetClientRect, MNC_CLOSE, WM_ERASEBKGND, WM_MENUCHAR, WM_SIZING,
        WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP,
        WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
    };

    // Borderless window has no menu bar; suppress Windows' default exclamation beep on Alt+key.
    if msg == WM_MENUCHAR {
        return (MNC_CLOSE << 16) as windows_sys::Win32::Foundation::LRESULT;
    }

    if msg == WM_ERASEBKGND && !DRAWN.load(Ordering::Relaxed) {
        unsafe {
            let dark = CreateSolidBrush(0x0016_1312); // #121316
            let mut area = std::mem::zeroed();
            GetClientRect(hwnd, &mut area);
            FillRect(wparam as HDC, &area, dark);
            DeleteObject(dark);
        }
        return 1;
    }

    if msg == WM_SIZING && lparam != 0 {
        let ratio = f64::from_bits(LOCKED_ASPECT_BITS.load(Ordering::Acquire));
        if ratio > 0.1 {
            let rect = unsafe { &mut *(lparam as *mut RECT) };
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            let scale = if dpi >= 96 { dpi as f64 / 96.0 } else { 1.0 };
            let min_h = (270.0 * scale).max((480.0 * scale) / ratio);
            let min_w = min_h * ratio;

            let cur_w = (rect.right - rect.left).max(1) as f64;
            let cur_h = (rect.bottom - rect.top).max(1) as f64;

            match wparam as u32 {
                WMSZ_LEFT => {
                    let nw = cur_w.max(min_w);
                    let nh = (nw / ratio).round();
                    rect.left = rect.right - nw.round() as i32;
                    rect.bottom = rect.top + nh as i32;
                }
                WMSZ_RIGHT => {
                    let nw = cur_w.max(min_w);
                    let nh = (nw / ratio).round();
                    rect.right = rect.left + nw.round() as i32;
                    rect.bottom = rect.top + nh as i32;
                }
                WMSZ_TOP => {
                    let nh = cur_h.max(min_h);
                    let nw = (nh * ratio).round();
                    rect.top = rect.bottom - nh.round() as i32;
                    rect.right = rect.left + nw as i32;
                }
                WMSZ_BOTTOM => {
                    let nh = cur_h.max(min_h);
                    let nw = (nh * ratio).round();
                    rect.bottom = rect.top + nh.round() as i32;
                    rect.right = rect.left + nw as i32;
                }
                edge @ (WMSZ_TOPLEFT | WMSZ_TOPRIGHT | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT) => {
                    // Orthogonal projection onto (ratio, 1.0) so dragging any corner smoothly grows & shrinks!
                    let scale = ((cur_w * ratio + cur_h) / (ratio * ratio + 1.0)).max(min_h);
                    let nw = (scale * ratio).round() as i32;
                    let nh = scale.round() as i32;
                    match edge {
                        WMSZ_TOPLEFT => {
                            rect.left = rect.right - nw;
                            rect.top = rect.bottom - nh;
                        }
                        WMSZ_TOPRIGHT => {
                            rect.right = rect.left + nw;
                            rect.top = rect.bottom - nh;
                        }
                        WMSZ_BOTTOMLEFT => {
                            rect.left = rect.right - nw;
                            rect.bottom = rect.top + nh;
                        }
                        WMSZ_BOTTOMRIGHT => {
                            rect.right = rect.left + nw;
                            rect.bottom = rect.top + nh;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            return 1;
        }
    }

    let orig = ORIG_WNDPROC.load(Ordering::Acquire);
    if orig != 0 {
        let orig_fn: unsafe extern "system" fn(
            windows_sys::Win32::Foundation::HWND,
            u32,
            windows_sys::Win32::Foundation::WPARAM,
            windows_sys::Win32::Foundation::LPARAM,
        ) -> windows_sys::Win32::Foundation::LRESULT = unsafe { std::mem::transmute(orig) };
        unsafe { CallWindowProcW(Some(orig_fn), hwnd, msg, wparam, lparam) }
    } else {
        0
    }
}

/// Detect whether the cursor is in the invisible border resize strip of our frameless window.
pub fn hit_test_resize_border(
    pos: egui::Pos2,
    size: egui::Vec2,
    border_px: f32,
) -> Option<ResizeDirection> {
    let left = pos.x <= border_px;
    let right = pos.x >= size.x - border_px;
    let top = pos.y <= border_px;
    let bottom = pos.y >= size.y - border_px;

    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

pub fn resize_cursor(dir: ResizeDirection) -> CursorIcon {
    match dir {
        ResizeDirection::East => CursorIcon::EResize,
        ResizeDirection::West => CursorIcon::WResize,
        ResizeDirection::North => CursorIcon::NResize,
        ResizeDirection::South => CursorIcon::SResize,
        ResizeDirection::NorthEast => CursorIcon::NeResize,
        ResizeDirection::NorthWest => CursorIcon::NwResize,
        ResizeDirection::SouthEast => CursorIcon::SeResize,
        ResizeDirection::SouthWest => CursorIcon::SwResize,
    }
}

/// Temporarily enable/disable Windows DWM window transition animations (prevents Win32's
/// double shrink/maximize animation when toggling borderless fullscreen from a maximized window).
pub fn set_dwm_transitions_disabled(window: &Window, disabled: bool) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute,
        };
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            let val: i32 = if disabled { 1 } else { 0 };
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                    (&val as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, disabled);
    }
}

/// Synchronously clear or apply `WS_MAXIMIZE` via Win32 `ShowWindow` so maximized <-> fullscreen
/// transitions happen in a single atomic tick with ZERO intermediate small-window frame or blue border.
pub fn sync_win_maximized(window: &Window, maximized: bool) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_RESTORE, ShowWindow};
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            unsafe {
                ShowWindow(hwnd, if maximized { SW_MAXIMIZE } else { SW_RESTORE });
            }
        }
    }
    #[cfg(not(windows))]
    {
        note_programmatic_resize(None);
        window.set_maximized(maximized);
    }
}

/// Restore a minimized window and bring it to the foreground cleanly (used for single-instance handoff).
pub fn bring_to_foreground(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
        };
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
    window.set_minimized(false);
    window.focus_window();
}

/// Minimum plausible saved window dimensions (rejects degenerate/minimized rects).
#[cfg(not(target_os = "macos"))]
const MIN_SAVED_WINDOW_W: u32 = 200;
#[cfg(not(target_os = "macos"))]
const MIN_SAVED_WINDOW_H: u32 = 150;

/// Clamp a saved Linux window placement against the currently connected monitors `(x, y, w, h)`
/// in physical pixels so a disconnected display can never strand the window off-screen.
/// On Wayland (`x`/`y` are `None`), only the dimensions are bounded; coordinates stay `None`.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn clamp_placement_to_monitors(
    saved: SavedWindowPlacement,
    monitors: &[(i32, i32, u32, u32)],
) -> (Option<(i32, i32)>, u32, u32) {
    let min_w = 540_u32;
    let min_h = 340_u32;
    if monitors.is_empty() {
        return (
            saved.x.zip(saved.y),
            saved.width.max(min_w),
            saved.height.max(min_h),
        );
    }

    let Some((x, y)) = saved.x.zip(saved.y) else {
        let (max_w, max_h) = monitors
            .iter()
            .max_by_key(|&&(_, _, w, h)| u64::from(w) * u64::from(h))
            .map(|&(_, _, w, h)| (w, h))
            .unwrap_or((1920, 1080));
        let w = saved.width.clamp(min_w.min(max_w), max_w.max(1));
        let h = saved.height.clamp(min_h.min(max_h), max_h.max(1));
        return (None, w, h);
    };

    let rx1 = i64::from(x);
    let ry1 = i64::from(y);
    let rx2 = rx1 + i64::from(saved.width);
    let ry2 = ry1 + i64::from(saved.height);
    let rcx = (rx1 + rx2) / 2;
    let rcy = (ry1 + ry2) / 2;

    // Prefer the monitor with the largest overlap; if none overlap (e.g. unplugged monitor),
    // pick the closest connected monitor by center distance.
    let target = monitors
        .iter()
        .copied()
        .max_by_key(|&(mx, my, mw, mh)| {
            let mx1 = i64::from(mx);
            let my1 = i64::from(my);
            let mx2 = mx1 + i64::from(mw);
            let my2 = my1 + i64::from(mh);
            let ix = (rx2.min(mx2) - rx1.max(mx1)).max(0);
            let iy = (ry2.min(my2) - ry1.max(my1)).max(0);
            let overlap = ix * iy;
            let mcx = (mx1 + mx2) / 2;
            let mcy = (my1 + my2) / 2;
            let dist_sq = (rcx - mcx).saturating_pow(2) + (rcy - mcy).saturating_pow(2);
            (overlap, std::cmp::Reverse(dist_sq))
        })
        .unwrap();

    let (mx, my, mw, mh) = target;
    let w = saved.width.clamp(min_w.min(mw), mw.max(1));
    let h = saved.height.clamp(min_h.min(mh), mh.max(1));
    let max_x = mx.saturating_add(mw.saturating_sub(w) as i32);
    let max_y = my.saturating_add(mh.saturating_sub(h) as i32);
    let cx = x.clamp(mx, max_x.max(mx));
    let cy = y.clamp(my, max_y.max(my));
    (Some((cx, cy)), w, h)
}

/// The window's actual outer rect (`GetWindowRect`, screen coordinates) converted to the
/// workspace coordinates `WINDOWPLACEMENT` uses: screen coordinates offset by how far the
/// monitor's work area is inset from the monitor (a taskbar docked left or top).
#[cfg(windows)]
fn win32_window_rect_in_workspace_coords(
    hwnd: windows_sys::Win32::Foundation::HWND,
) -> Option<windows_sys::Win32::Foundation::RECT> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut r) } == 0 || r.right <= r.left || r.bottom <= r.top {
        return None;
    }
    let hmon = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_null() {
        return None;
    }
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(hmon, &mut info) } == 0 {
        return None;
    }
    let dx = info.rcMonitor.left - info.rcWork.left;
    let dy = info.rcMonitor.top - info.rcWork.top;
    Some(RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    })
}

/// Capture the window's current placement for persistence on Windows and Linux.
///
/// - **Windows:** queries `GetWindowPlacement` for the show state. Maximized windows save the
///   un-maximized `rcNormalPosition`; normal (including snapped) windows save their actual
///   rect; minimized windows keep `prev`'s rect. All in workspace coordinates.
/// - **macOS:** persists natively via `macos::save_window_frame` (`NSWindow` `UserDefaults`);
///   returns `None`.
/// - **Linux:** records `outer_position()` (X11; `None` on Wayland) and `inner_size()`,
///   preserving `prev`'s un-maximized rect while maximized.
pub fn capture_window_placement(
    window: &Window,
    prev: Option<SavedWindowPlacement>,
) -> Option<SavedWindowPlacement> {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WINDOWPLACEMENT,
            WPF_RESTORETOMAXIMIZED,
        };
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return None;
        };
        let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if unsafe { GetWindowPlacement(hwnd, &mut wp) } == 0 {
            return None;
        }
        let minimized = wp.showCmd == SW_SHOWMINIMIZED as u32;
        let maximized = wp.showCmd == SW_SHOWMAXIMIZED as u32
            || (minimized && (wp.flags & WPF_RESTORETOMAXIMIZED) != 0);
        // A snapped window (Win+Arrow, edge drag, Snap Layouts, vertical maximize) still reports
        // SW_SHOWNORMAL, but `rcNormalPosition` is its pre-snap floating rect. Like Chrome and
        // VS Code, save where the window actually is so it reopens exactly where it was left.
        // While minimized the visible rect is meaningless, so keep the last one captured.
        if minimized && let Some(mut p) = prev {
            p.maximized = maximized;
            return Some(p);
        }
        let r = if !minimized && !maximized {
            win32_window_rect_in_workspace_coords(hwnd).unwrap_or(wp.rcNormalPosition)
        } else {
            wp.rcNormalPosition
        };
        if r.right <= r.left || r.bottom <= r.top {
            return None;
        }
        let width = (r.right - r.left) as u32;
        let height = (r.bottom - r.top) as u32;
        if width < MIN_SAVED_WINDOW_W || height < MIN_SAVED_WINDOW_H {
            return None;
        }
        Some(SavedWindowPlacement {
            x: Some(r.left),
            y: Some(r.top),
            width,
            height,
            maximized,
        })
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (window, prev);
        None
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let maximized = window.is_maximized();
        if maximized && let Some(mut p) = prev {
            p.maximized = true;
            return Some(p);
        }
        let inner = window.inner_size();
        if inner.width < MIN_SAVED_WINDOW_W || inner.height < MIN_SAVED_WINDOW_H {
            return prev;
        }
        let pos = window.outer_position().ok();
        Some(SavedWindowPlacement {
            x: pos.map(|p| p.x),
            y: pos.map(|p| p.y),
            width: inner.width,
            height: inner.height,
            maximized,
        })
    }
}

/// Restore the window's saved monitor, position, and size while the window is still hidden.
/// Returns `true` if the window should be revealed maximized.
///
/// - **Windows:** applies `SetWindowPlacement` with `SW_HIDE`, so Windows itself validates and
///   clamps `rcNormalPosition` onto an active monitor before any frame is shown.
/// - **macOS:** delegates to AppKit's native `-[NSWindow setFrameUsingName:]`.
/// - **Linux:** clamps X11 coordinates against `available_monitors()`, sets `inner_size` and
///   (on X11) `outer_position`; Wayland restores size/maximized state and lets the compositor place.
pub fn restore_window_placement(window: &Window, saved: Option<SavedWindowPlacement>) -> bool {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SW_HIDE, SetWindowPlacement, WINDOWPLACEMENT,
        };
        let Some(saved) = saved else {
            return false;
        };
        let (Some(x), Some(y)) = (saved.x, saved.y) else {
            return false;
        };
        if saved.width < MIN_SAVED_WINDOW_W || saved.height < MIN_SAVED_WINDOW_H {
            return false;
        }
        let Ok(handle) = window.window_handle() else {
            return false;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return false;
        };
        let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        wp.showCmd = SW_HIDE as u32;
        wp.rcNormalPosition = RECT {
            left: x,
            top: y,
            right: x.saturating_add(saved.width as i32),
            bottom: y.saturating_add(saved.height as i32),
        };
        unsafe {
            let dpi_before = GetDpiForWindow(hwnd);
            if SetWindowPlacement(hwnd, &wp) != 0 {
                // On cross-DPI monitor moves, winit's WM_DPICHANGED handler can rescale the
                // rect on the first call; re-applying once restores the exact saved bounds.
                let dpi_after = GetDpiForWindow(hwnd);
                if dpi_after != dpi_before {
                    let _ = SetWindowPlacement(hwnd, &wp);
                }
            }
        }
        saved.maximized
    }
    #[cfg(target_os = "macos")]
    {
        let _ = saved;
        let _ = macos::restore_window_frame(window);
        false
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(saved) = saved else {
            return false;
        };
        if saved.width < MIN_SAVED_WINDOW_W || saved.height < MIN_SAVED_WINDOW_H {
            return false;
        }
        let monitors: Vec<(i32, i32, u32, u32)> = window
            .available_monitors()
            .map(|m| {
                let p = m.position();
                let s = m.size();
                (p.x, p.y, s.width, s.height)
            })
            .collect();
        let (pos, w, h) = clamp_placement_to_monitors(saved, &monitors);
        note_programmatic_resize(Some((w, h)));
        let _ = window.request_inner_size(PhysicalSize::new(w, h));
        if let Some((x, y)) = pos {
            window.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        saved.maximized
    }
}

/// Whether the window is dark from the start instead of white until something is drawn on it. It
/// can then appear before OpenGL is ready.
pub const WINDOW_PAINTS_ITSELF: bool = cfg!(windows);

/// Reveal the window, optionally maximized in one step. It has to be dark by then, see
/// `WINDOW_PAINTS_ITSELF`.
pub fn reveal_window(window: &Window, maximized: bool) {
    #[cfg(windows)]
    {
        if maximized {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWMAXIMIZED, ShowWindow};
            if let Ok(handle) = window.window_handle()
                && let RawWindowHandle::Win32(win32) = handle.as_raw()
            {
                let hwnd = win32.hwnd.get() as windows_sys::Win32::Foundation::HWND;
                unsafe {
                    ShowWindow(hwnd, SW_SHOWMAXIMIZED);
                }
            }
        }
        window.set_visible(true);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = maximized;
        window.set_visible(true);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        window.set_visible(true);
        if maximized {
            note_programmatic_resize(None);
            window.set_maximized(true);
        }
    }
}

/// End this process without waiting for its threads or running any library's clean-up code.
#[cfg(windows)]
pub fn end_process() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: the handle always stands for this process.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

/// End this process without waiting for its threads or running any library's clean-up code.
#[cfg(target_os = "macos")]
pub fn end_process() {
    unsafe extern "C" {
        fn _exit(status: std::ffi::c_int) -> !;
    }
    // SAFETY: may be called at any time, and nothing runs after it.
    unsafe { _exit(0) }
}

/// Reveal an exported file in the native OS file manager (`explorer.exe /select,<path>` on Windows).
pub fn show_in_folder(path: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // org.freedesktop.FileManager1.ShowItems opens the folder with the file selected
        // (Nautilus, Dolphin, Nemo, Thunar, ...). Fall back to opening the folder.
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let uri = file_uri(&path);
            let shown = std::process::Command::new("dbus-send")
                .args([
                    "--session",
                    "--print-reply",
                    "--dest=org.freedesktop.FileManager1",
                    "--type=method_call",
                    "/org/freedesktop/FileManager1",
                    "org.freedesktop.FileManager1.ShowItems",
                    &format!("array:string:{uri}"),
                    "string:",
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !shown && let Some(parent) = path.parent() {
                let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
            }
        });
    }
}

/// `file://` URI with RFC 3986 percent-encoding of everything but unreserved bytes and `/`.
#[cfg(all(unix, not(target_os = "macos")))]
fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_to_landscape_preserves_visual_area() {
        // Portrait 9:16 window (510x907) switching to landscape 16:9 on a 1920x1080 work area.
        let next = compute_fit_size(1920, 1080, (510, 907), 1920.0, 1080.0, 1.0).unwrap();
        assert_eq!((next.width, next.height), (907, 510));

        // Symmetric round-trip back to portrait 9:16 restores the original window size.
        let back =
            compute_fit_size(1080, 1920, (next.width, next.height), 1920.0, 1080.0, 1.0).unwrap();
        assert_eq!((back.width, back.height), (510, 907));

        // A large user-sized window (e.g. 100% 1080p filling the work area) stays full size
        // on switch instead of shrinking down to an artificial 84% cap.
        let same_big = compute_fit_size(1920, 1080, (1835, 1032), 1920.0, 1032.0, 1.0);
        assert_eq!(same_big, None);
    }

    #[test]
    fn zoom_presets_scale_native_pixels_and_clamp() {
        // 1920x1080 video on a 2560x1400 work area at 1x scale.
        let z25 =
            compute_zoom_size(1920, 1080, 2560.0, 1400.0, 1.0, WindowZoom::Percent(0.25)).unwrap();
        let z50 =
            compute_zoom_size(1920, 1080, 2560.0, 1400.0, 1.0, WindowZoom::Percent(0.5)).unwrap();
        let z100 =
            compute_zoom_size(1920, 1080, 2560.0, 1400.0, 1.0, WindowZoom::Percent(1.0)).unwrap();
        let z200 =
            compute_zoom_size(1920, 1080, 2560.0, 1400.0, 1.0, WindowZoom::Percent(2.0)).unwrap();
        let fit = compute_zoom_size(1920, 1080, 2560.0, 1400.0, 1.0, WindowZoom::AutoFit).unwrap();

        assert_eq!((z25.width, z25.height), (480, 270));
        assert_eq!((z50.width, z50.height), (960, 540));
        assert_eq!((z100.width, z100.height), (1920, 1080));
        // 200% (3840x2160) clamps to work height 1400 while preserving 16:9.
        assert_eq!((z200.width, z200.height), (2489, 1400));
        // MPC-HC AutoFit (40%-80% work area): 1920x1080 is inside [40%, 80%] of 2560x1400, so
        // it stays at 100% native pixels; a 4K video scales down to 80% height (1991x1120); a
        // tiny 360p video scales up to 40% height (996x560).
        assert_eq!((fit.width, fit.height), (1920, 1080));
        let fit_4k =
            compute_zoom_size(3840, 2160, 2560.0, 1400.0, 1.0, WindowZoom::AutoFit).unwrap();
        assert_eq!((fit_4k.width, fit_4k.height), (1991, 1120));
        let fit_small =
            compute_zoom_size(640, 360, 2560.0, 1400.0, 1.0, WindowZoom::AutoFit).unwrap();
        assert_eq!((fit_small.width, fit_small.height), (996, 560));
    }

    #[test]
    fn portrait_minimum_keeps_controls_on_short_screens() {
        let zoom = compute_zoom_size(1080, 1920, 1366.0, 728.0, 1.0, WindowZoom::AutoFit).unwrap();
        let fit = compute_fit_size(1080, 1920, (960, 540), 1366.0, 728.0, 1.0).unwrap();
        assert_eq!((zoom.width, zoom.height), (480, 728));
        assert_eq!(fit, zoom);
    }

    #[test]
    fn zoom_respects_logical_minimum_on_hidpi() {
        // 1280x720 at 25% would be 320x180, which must clamp up to 480x270 * scale.
        let z25 =
            compute_zoom_size(1280, 720, 3024.0, 1800.0, 2.0, WindowZoom::Percent(0.25)).unwrap();
        assert_eq!((z25.width, z25.height), (960, 540));
    }

    #[test]
    fn clamped_centered_origin_keeps_growing_window_on_screen() {
        // Portrait window near the right edge growing into a wide landscape window.
        let (x, y) = clamped_centered_origin(
            (1350.0, 100.0),
            (510.0, 907.0),
            (907.0, 510.0),
            (0.0, 0.0, 1920.0, 1040.0),
        );
        assert!(x >= 0.0 && x + 907.0 <= 1920.0);
        assert!(y >= 0.0 && y + 510.0 <= 1040.0);
        // Right edge clamped cleanly to 1920.
        assert!((x - (1920.0 - 907.0)).abs() < 0.01);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn programmatic_resizes_are_not_user_resizes() {
        use std::time::{Duration, Instant};
        let set = |age: Duration, target: Option<(u32, u32)>| {
            *PROGRAMMATIC_RESIZE.lock().unwrap() = Some((Instant::now() - age, target));
        };

        // The window manager applying vide's request, plus any follow-up within the grace.
        note_programmatic_resize(Some((1280, 720)));
        assert!(is_programmatic_resize((1280, 720)));
        assert!(is_programmatic_resize((1300, 700)));

        // After the grace window, other sizes are the user's.
        set(Duration::from_secs(1), Some((1280, 720)));
        assert!(!is_programmatic_resize((1600, 900)));
        assert!(!is_programmatic_resize((1280, 720)));

        // A slow window manager landing exactly on the requested size still counts, once.
        set(Duration::from_secs(1), Some((1280, 720)));
        assert!(is_programmatic_resize((1280, 720)));
        assert!(!is_programmatic_resize((1280, 720)));

        // Maximize/fullscreen requests have no known size: grace window only.
        set(Duration::from_millis(100), None);
        assert!(is_programmatic_resize((2560, 1440)));
        set(Duration::from_secs(1), None);
        assert!(!is_programmatic_resize((2560, 1440)));
    }

    #[test]
    fn clamp_placement_to_monitors_preserves_second_monitor_and_handles_disconnect() {
        let dual = [(0, 0, 1920, 1080), (1920, 0, 2560, 1440)];
        let on_second = SavedWindowPlacement {
            x: Some(2100),
            y: Some(150),
            width: 1240,
            height: 720,
            maximized: false,
        };
        // Window fully inside the second monitor keeps its exact position and size.
        assert_eq!(
            clamp_placement_to_monitors(on_second, &dual),
            (Some((2100, 150)), 1240, 720)
        );

        // If the second monitor is unplugged, clamp cleanly onto the primary monitor.
        let single = [(0, 0, 1920, 1080)];
        assert_eq!(
            clamp_placement_to_monitors(on_second, &single),
            (Some((1920 - 1240, 150)), 1240, 720)
        );

        // Wayland (no saved coordinates) preserves size without fabricating a position.
        let wayland = SavedWindowPlacement {
            x: None,
            y: None,
            width: 1600,
            height: 900,
            maximized: true,
        };
        assert_eq!(
            clamp_placement_to_monitors(wayland, &single),
            (None, 1600, 900)
        );
    }
}
