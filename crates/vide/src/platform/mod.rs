#[cfg(target_os = "macos")]
pub mod macos;

use std::path::Path;
#[cfg(windows)]
use std::sync::atomic::AtomicIsize;
use std::sync::atomic::{AtomicU64, Ordering};
use winit::dpi::PhysicalSize;
use winit::window::{CursorIcon, ResizeDirection, Window};

/// macOS and Linux use the system's own title bar and window buttons; Windows draws vide's.
pub const NATIVE_DECORATIONS: bool = cfg!(not(windows));

/// Locked aspect ratio (width / height) as f64 bits; 0.0 means unlocked.
static LOCKED_ASPECT_BITS: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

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
        window.set_fullscreen(on.then(|| Fullscreen::Borderless(window.current_monitor())));
    }
}

/// Resize the windowed app to match the exact video aspect ratio (zero black bars),
/// keeping it comfortably within the current monitor bounds. With the lock setting off the
/// window is left exactly as the user sized it.
pub fn fit_window_to_video_aspect(window: &Window, video_w: u32, video_h: u32, lock: bool) {
    if video_w == 0 || video_h == 0 || !lock {
        set_locked_aspect_ratio(None);
        return;
    }
    set_locked_aspect_ratio(Some(video_w as f64 / video_h as f64));

    if is_fullscreen(window) || window.is_maximized() {
        return;
    }
    if let Some(target) = video_fit_size(window, video_w, video_h) {
        let _ = window.request_inner_size(target);
    }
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
    let (tw, th) = (w.round() as u32, h.round() as u32);
    (cur.width.abs_diff(tw) > 1 || cur.height.abs_diff(th) > 1).then(|| PhysicalSize::new(tw, th))
}

/// Inner size that fits the video aspect around the current window, or `None` if the window
/// already matches (within a pixel).
pub fn video_fit_size(window: &Window, video_w: u32, video_h: u32) -> Option<PhysicalSize<u32>> {
    if video_w == 0 || video_h == 0 {
        return None;
    }
    let ratio = video_w as f64 / video_h as f64;

    let cur = window.inner_size();
    let scale = window.scale_factor().max(1.0);
    let monitor_sz = window
        .current_monitor()
        .map(|m| m.size())
        .unwrap_or(PhysicalSize::new(1920, 1080));

    let max_w = (monitor_sz.width as f64 * 0.86).max(640.0 * scale);
    let max_h = (monitor_sz.height as f64 * 0.84).max(400.0 * scale);
    let min_w_bound = 480.0 * scale;
    let min_h_bound = 270.0 * scale;

    // Keep roughly the current window's visual footprint while locking exact aspect ratio
    let cur_w = (cur.width as f64).max(520.0 * scale);
    let mut target_w = cur_w;
    let mut target_h = target_w / ratio;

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

    let tw = target_w.round().max(1.0) as u32;
    let th = target_h.round().max(1.0) as u32;
    (cur.width.abs_diff(tw) > 1 || cur.height.abs_diff(th) > 1).then(|| PhysicalSize::new(tw, th))
}

/// Animated resize of the window to a new inner size, keeping its center fixed. Used when the
/// aspect lock is switched on so the window visibly closes in on the video. (macOS uses
/// AppKit's own window animation instead: see `macos::animate_to_size`.)
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct ResizeAnim {
    start: Option<std::time::Instant>,
    target_px: (i32, i32),
    /// Center and starting size, in physical pixels.
    center: Option<(f64, f64)>,
    from: (f64, f64),
    to: (f64, f64),
    /// Outer minus inner size (title bar / frame), physical pixels.
    border: (f64, f64),
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
impl ResizeAnim {
    pub const DURATION: std::time::Duration = std::time::Duration::from_millis(280);

    pub fn begin(window: &Window, target: PhysicalSize<u32>) -> Option<Self> {
        let inner = window.inner_size();
        let outer = window.outer_size();
        // Wayland never reports a position; the window then resizes from its anchor.
        let center = window.outer_position().ok().map(|p| {
            (
                p.x as f64 + outer.width as f64 / 2.0,
                p.y as f64 + outer.height as f64 / 2.0,
            )
        });
        Some(Self {
            start: None,
            target_px: (target.width as i32, target.height as i32),
            center,
            from: (inner.width as f64, inner.height as f64),
            to: (target.width as f64, target.height as f64),
            border: (
                outer.width.saturating_sub(inner.width) as f64,
                outer.height.saturating_sub(inner.height) as f64,
            ),
        })
    }

    /// Final inner size in physical pixels.
    pub fn target_px(&self) -> (i32, i32) {
        self.target_px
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
        let t = (start.elapsed().as_secs_f64() / Self::DURATION.as_secs_f64()).min(1.0);
        // Same smoothstep curve as the app's HUD, popover and sheet transitions.
        let e = t * t * (3.0 - 2.0 * t);
        let w = self.from.0 + (self.to.0 - self.from.0) * e;
        let h = self.from.1 + (self.to.1 - self.from.1) * e;
        let _ = window.request_inner_size(PhysicalSize::new(w.round() as u32, h.round() as u32));
        if let Some((cx, cy)) = self.center {
            window.set_outer_position(winit::dpi::PhysicalPosition::new(
                (cx - (w + self.border.0) / 2.0).round() as i32,
                (cy - (h + self.border.1) / 2.0).round() as i32,
            ));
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
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, WM_SIZING, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_LEFT,
        WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
    };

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
