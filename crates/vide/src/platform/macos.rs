//! macOS (AppKit) integration for the vide window.
//!
//! The window uses native traffic lights over a transparent, full-size-content title bar, so
//! the video still runs edge to edge. What winit doesn't cover:
//! - The aspect-ratio lock (`contentAspectRatio`) and fading the traffic lights with the HUD.
//! - Files opened from Finder (double-click, "Open With", dropping on the Dock icon) arrive
//!   as `application:openURLs:` on the app delegate, never as argv.
//! - Cmd+Q, Dock "Quit", logout, restart and shutdown call `-[NSApplication terminate:]`, which
//!   would exit without vide's shutdown path (resume-position save). vide answers
//!   `NSTerminateLater`, runs its normal shutdown, then lets the terminate go ahead.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::sel;
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply, NSView, NSWindow, NSWindowButton};
use objc2_foundation::{MainThreadMarker, NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

// ---------------------------------------------------------------------------------------------
// NSWindow access
// ---------------------------------------------------------------------------------------------

fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    // SAFETY: winit hands out a valid NSView pointer for the lifetime of the window, and every
    // caller runs on the main thread inside the event loop.
    let view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    view.window()
}

// ---------------------------------------------------------------------------------------------
// Title bar and resizing
// ---------------------------------------------------------------------------------------------

/// Locked frame aspect ratio as f64 bits; 0.0 means unlocked.
static ASPECT_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn locked_aspect() -> Option<f64> {
    let r = f64::from_bits(ASPECT_BITS.load(std::sync::atomic::Ordering::Acquire));
    (r > 0.1).then_some(r)
}

/// Push the lock to AppKit. Frame aspect == content aspect with the full-size content view.
fn apply_aspect(w: &NSWindow) {
    match locked_aspect() {
        // SAFETY: plain setter, main thread.
        Some(r) => unsafe { w.setAspectRatio(NSSize::new(r, 1.0)) },
        // Setting resize increments is how AppKit clears an aspect ratio.
        None => w.setResizeIncrements(NSSize::new(1.0, 1.0)),
    }
}

/// Lock (or unlock) live resizing to an aspect ratio, the way IINA does: AppKit's own
/// `NSWindow.aspectRatio`, enforced natively during the drag.
pub fn set_aspect_ratio(window: &Window, ratio: Option<f64>) {
    ASPECT_BITS.store(
        ratio.unwrap_or(0.0).to_bits(),
        std::sync::atomic::Ordering::Release,
    );
    if let Some(w) = ns_window(window) {
        apply_aspect(&w);
    }
}

type LiveResizeImp = unsafe extern "C" fn(&AnyObject, Sel, &AnyObject);
static ORIG_WILL_START: OnceLock<Option<LiveResizeImp>> = OnceLock::new();
static ORIG_DID_END: OnceLock<Option<LiveResizeImp>> = OnceLock::new();

/// winit sets `contentResizeIncrements` when a live resize starts and ends, and AppKit treats
/// resize increments and aspect ratios as mutually exclusive, so the lock would be cleared on
/// every drag. These wrappers run winit's implementation, then re-apply the lock.
extern "C" fn will_start_live_resize(this: &AnyObject, cmd: Sel, note: &AnyObject) {
    if let Some(Some(orig)) = ORIG_WILL_START.get() {
        // SAFETY: winit's original implementation, same receiver/selector/argument.
        unsafe { orig(this, cmd, note) };
    }
    reapply_from_notification(note);
}

extern "C" fn did_end_live_resize(this: &AnyObject, cmd: Sel, note: &AnyObject) {
    if let Some(Some(orig)) = ORIG_DID_END.get() {
        // SAFETY: as above.
        unsafe { orig(this, cmd, note) };
    }
    reapply_from_notification(note);
}

fn reapply_from_notification(note: &AnyObject) {
    // SAFETY: the notification object of an NSWindow notification is the NSWindow.
    let w: Option<&NSWindow> = unsafe { objc2::msg_send![note, object] };
    if let Some(w) = w {
        apply_aspect(w);
    }
}

const WINDOW_FRAME_AUTOSAVE_NAME: &str = "VideMainWindow";

/// Restore the window's last saved screen, position, and size via AppKit's native
/// `-[NSWindow setFrameUsingName:]` (backed by `UserDefaults`). AppKit natively handles
/// multi-monitor coordinates, disconnected displays, and Menu Bar / Dock clamping.
pub fn restore_window_frame(window: &Window) -> bool {
    let Some(w) = ns_window(window) else {
        return false;
    };
    let name = NSString::from_str(WINDOW_FRAME_AUTOSAVE_NAME);
    // SAFETY: main-thread AppKit call with a valid NSString.
    unsafe { objc2::msg_send![&*w, setFrameUsingName: &*name] }
}

/// Persist the window's current screen, position, and size via AppKit's native
/// `-[NSWindow saveFrameUsingName:]`. Saving explicitly (instead of permanently binding
/// `frameAutosaveName`) keeps simple-fullscreen frames from overwriting the normal frame.
pub fn save_window_frame(window: &Window) {
    let Some(w) = ns_window(window) else {
        return;
    };
    let name = NSString::from_str(WINDOW_FRAME_AUTOSAVE_NAME);
    // SAFETY: main-thread AppKit call with a valid NSString.
    let _: () = unsafe { objc2::msg_send![&*w, saveFrameUsingName: &*name] };
}

/// Wrap winit's live-resize delegate methods (once) so the aspect lock survives them, and
/// set a dark window background so newly exposed edges during a grow animation never flash.
pub fn install_resize_constraint(window: &Window) {
    let Some(w) = ns_window(window) else { return };
    // Match vide's dark #121316 canvas so any edge exposed mid-resize never flashes white.
    unsafe {
        let color_cls = objc2::class!(NSColor);
        let bg: *mut AnyObject = objc2::msg_send![
            color_cls,
            colorWithSRGBRed: 0.071_f64,
            green: 0.075_f64,
            blue: 0.086_f64,
            alpha: 1.0_f64
        ];
        if !bg.is_null() {
            let _: () = objc2::msg_send![&*w, setBackgroundColor: bg];
        }
    }
    // SAFETY: plain getter, main thread.
    let Some(delegate) = (unsafe { w.delegate() }) else {
        return;
    };
    if ORIG_WILL_START.get().is_some() {
        return;
    }
    let obj = Retained::as_ptr(&delegate) as *const AnyObject;
    // SAFETY: replacing two methods on winit's delegate class with wrappers that forward to the
    // originals with identical signatures ("v@:@"). Main thread, before any resize.
    unsafe {
        let cls = (*obj).class() as *const AnyClass as *mut objc2::ffi::objc_class;
        let swap = |sel: Sel, imp: LiveResizeImp| -> Option<LiveResizeImp> {
            let old = objc2::ffi::class_replaceMethod(
                cls,
                sel.as_ptr(),
                std::mem::transmute::<LiveResizeImp, objc2::ffi::IMP>(imp),
                c"v@:@".as_ptr(),
            );
            old.map(|f| std::mem::transmute::<_, LiveResizeImp>(f))
        };
        let _ = ORIG_WILL_START.set(swap(
            sel!(windowWillStartLiveResize:),
            will_start_live_resize,
        ));
        let _ = ORIG_DID_END.set(swap(sel!(windowDidEndLiveResize:), did_end_live_resize));
    }
}

/// Fade the traffic lights (close / minimise / zoom), so they hide with the playback HUD.
pub fn set_traffic_lights_alpha(window: &Window, alpha: f64) {
    let Some(w) = ns_window(window) else { return };
    for b in [
        NSWindowButton::NSWindowCloseButton,
        NSWindowButton::NSWindowMiniaturizeButton,
        NSWindowButton::NSWindowZoomButton,
    ] {
        if let Some(button) = w.standardWindowButton(b) {
            // SAFETY: plain setter on a live button, main thread.
            unsafe { button.setAlphaValue(alpha) };
        }
    }
}

// ---------------------------------------------------------------------------------------------
// App delegate: Finder file opens + Cmd+Q
// ---------------------------------------------------------------------------------------------

type OpenFn = Box<dyn Fn(Vec<PathBuf>) + Send + Sync>;
type QuitFn = Box<dyn Fn() + Send + Sync>;

static OPEN_HANDLER: OnceLock<OpenFn> = OnceLock::new();
static QUIT_HANDLER: OnceLock<QuitFn> = OnceLock::new();
/// Files Finder asked us to open before the window existed (they arrive between
/// `applicationWillFinishLaunching` and `applicationDidFinishLaunching`). `None` once drained.
static LAUNCH_OPENS: Mutex<Option<Vec<PathBuf>>> = Mutex::new(Some(Vec::new()));

extern "C" fn application_open_urls(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &NSApplication,
    urls: &NSArray<NSURL>,
) {
    let paths: Vec<PathBuf> = urls
        .iter()
        .filter_map(|url| unsafe { url.path() })
        .map(|p| PathBuf::from(p.to_string()))
        .collect();
    if paths.is_empty() {
        return;
    }
    let mut pending = LAUNCH_OPENS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = pending.as_mut() {
        list.extend(paths);
    } else if let Some(handler) = OPEN_HANDLER.get() {
        drop(pending);
        handler(paths);
    }
}

extern "C" fn application_should_terminate(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &NSApplication,
) -> NSApplicationTerminateReply {
    match QUIT_HANDLER.get() {
        Some(quit) => {
            // Defer the answer until vide's own shutdown has run (`reply_terminate`). Answering
            // "cancel" here would also cancel a logout, restart or shutdown of the whole Mac.
            TERMINATE_PENDING.store(true, std::sync::atomic::Ordering::Release);
            quit();
            NSApplicationTerminateReply::NSTerminateLater
        }
        None => NSApplicationTerminateReply::NSTerminateNow,
    }
}

/// Set while AppKit waits for `replyToApplicationShouldTerminate:`.
static TERMINATE_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Let a deferred `terminate:` (Cmd+Q, Dock Quit, logout, restart, shutdown) go ahead. Call it
/// once vide's shutdown has saved its state; it does nothing when no terminate is pending.
pub fn reply_terminate() {
    if !TERMINATE_PENDING.swap(false, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: main thread; AppKit is waiting for exactly this reply.
    unsafe { app.replyToApplicationShouldTerminate(true) };
}

/// Teach winit's application delegate two extra `NSApplicationDelegate` methods.
///
/// winit 0.30 installs its own delegate in `EventLoop::build` and panics if it is replaced, and
/// it implements neither method, so they are added to its class at runtime. Must run after
/// `EventLoop::build` and before `run_app` (Finder delivers launch files before
/// `applicationDidFinishLaunching:`).
pub fn install_app_delegate(on_open: OpenFn, on_quit: QuitFn) {
    let _ = OPEN_HANDLER.set(on_open);
    let _ = QUIT_HANDLER.set(on_quit);
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = (unsafe { app.delegate() }) else {
        return;
    };
    // SAFETY: ProtocolObject is a transparent wrapper around an Objective-C object.
    let obj: &AnyObject = unsafe { &*(Retained::as_ptr(&delegate) as *const AnyObject) };
    let cls: *const AnyClass = obj.class();
    unsafe {
        let cls = cls as *mut objc2::ffi::objc_class;
        objc2::ffi::class_addMethod(
            cls,
            sel!(application:openURLs:).as_ptr(),
            std::mem::transmute::<
                extern "C" fn(&AnyObject, Sel, &NSApplication, &NSArray<NSURL>),
                objc2::ffi::IMP,
            >(application_open_urls),
            c"v@:@@".as_ptr(),
        );
        objc2::ffi::class_addMethod(
            cls,
            sel!(applicationShouldTerminate:).as_ptr(),
            std::mem::transmute::<
                extern "C" fn(&AnyObject, Sel, &NSApplication) -> NSApplicationTerminateReply,
                objc2::ffi::IMP,
            >(application_should_terminate),
            c"Q@:@".as_ptr(),
        );
    }
    // Re-assign so AppKit re-reads which optional delegate methods are implemented.
    app.setDelegate(Some(&delegate));
}

/// Files Finder handed us during launch. After this call, further opens go to the handler.
pub fn take_launch_opens() -> Vec<PathBuf> {
    LAUNCH_OPENS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default()
}

/// Re-assert the full screen frame (including the menu-bar strip) while in simple fullscreen.
///
/// winit sets the frame in the same tick it asks AppKit to hide the menu bar, while the bar is
/// still on screen; AppKit may clamp the frame below it. Re-applying it a few frames later,
/// once the bar is hidden, guarantees edge-to-edge coverage. No-op when already correct.
pub fn fill_screen(window: &Window) {
    let Some(w) = ns_window(window) else {
        return;
    };
    if let Some(screen) = w.screen() {
        let frame = screen.frame();
        if w.frame() != frame {
            w.setFrame_display(frame, true);
        }
    }
}

/// Usable screen size (excluding menu bar and Dock) in physical pixels.
pub fn visible_screen_size_px(window: &Window) -> Option<(f64, f64)> {
    let w = ns_window(window)?;
    let vis = w.screen()?.visibleFrame();
    let scale = window.scale_factor().max(1.0);
    Some((vis.size.width * scale, vis.size.height * scale))
}

/// Compute a target AppKit frame of `(width_px, height_px)` centered on the window's current
/// frame and clamped inside its screen's visible area (excluding menu bar and Dock).
fn centered_target_frame(w: &NSWindow, scale: f64, width_px: u32, height_px: u32) -> NSRect {
    let f = w.frame();
    let (nw, nh) = (
        (width_px as f64 / scale).round(),
        (height_px as f64 / scale).round(),
    );
    let mut x = (f.origin.x + (f.size.width - nw) / 2.0).round();
    let mut y = (f.origin.y + (f.size.height - nh) / 2.0).round();
    if let Some(screen) = w.screen() {
        let vis = screen.visibleFrame();
        let max_x = vis.origin.x + (vis.size.width - nw).max(0.0);
        let max_y = vis.origin.y + (vis.size.height - nh).max(0.0);
        x = x.clamp(vis.origin.x, max_x).round();
        y = y.clamp(vis.origin.y, max_y).round();
    }
    NSRect::new(NSPoint::new(x, y), NSSize::new(nw, nh))
}

/// Resize the window immediately to `(width_px, height_px)`, centered on its current frame
/// and clamped within the visible screen area.
pub fn set_centered_size(window: &Window, width_px: u32, height_px: u32) -> bool {
    let Some(w) = ns_window(window) else {
        return false;
    };
    let scale = window.scale_factor().max(0.5);
    let target = centered_target_frame(&w, scale, width_px, height_px);
    w.setFrame_display(target, true);
    true
}

/// Cocoa screen-point rectangle `(x, y, width, height)`.
pub type FrameRect = (f64, f64, f64, f64);

/// Current and target window frames in Cocoa screen points `(x, y, w, h)`.
/// When `target_pos` is `None`, centers on the current frame clamped to the monitor.
pub fn resize_endpoints_to(
    window: &Window,
    width_px: u32,
    height_px: u32,
    target_pos: Option<winit::dpi::PhysicalPosition<i32>>,
) -> Option<(FrameRect, FrameRect)> {
    let w = ns_window(window)?;
    let scale = window.scale_factor().max(0.5);
    let from = w.frame();
    let to = if let Some(tp) = target_pos {
        let tw = (width_px as f64 / scale).max(1.0);
        let th = (height_px as f64 / scale).max(1.0);
        let cur_top_px = window.outer_position().ok().map(|p| p.y as f64);
        let cur_left_px = window.outer_position().ok().map(|p| p.x as f64);
        if let (Some(cx), Some(cy)) = (cur_left_px, cur_top_px) {
            let dx = (tp.x as f64 - cx) / scale;
            let dy = (tp.y as f64 - cy) / scale;
            let to_top = (from.origin.y + from.size.height) - dy;
            NSRect::new(
                NSPoint::new(from.origin.x + dx, to_top - th),
                NSSize::new(tw, th),
            )
        } else {
            centered_target_frame(&w, scale, width_px, height_px)
        }
    } else {
        centered_target_frame(&w, scale, width_px, height_px)
    };
    Some((
        (
            from.origin.x,
            from.origin.y,
            from.size.width,
            from.size.height,
        ),
        (to.origin.x, to.origin.y, to.size.width, to.size.height),
    ))
}

/// Set the window frame in Cocoa screen points in one atomic AppKit call (`display: false` so
/// AppKit does not flush an empty backing store before our OpenGL swap).
pub fn set_frame(window: &Window, x: f64, y: f64, w: f64, h: f64) {
    if let Some(win) = ns_window(window) {
        win.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), false);
    }
}

/// Scoped `CATransaction` with implicit actions disabled so `NSWindow::setFrame` and the
/// matching OpenGL `update` + `finish` + `flushBuffer` commit together on the same refresh.
pub struct ResizeTransaction;

pub fn begin_resize_transaction() -> ResizeTransaction {
    // SAFETY: CATransaction class methods on the main thread (QuartzCore is linked by AppKit).
    unsafe {
        let cls = objc2::class!(CATransaction);
        let _: () = objc2::msg_send![cls, begin];
        let _: () = objc2::msg_send![cls, setDisableActions: true];
    }
    ResizeTransaction
}

impl Drop for ResizeTransaction {
    fn drop(&mut self) {
        // SAFETY: paired 1:1 with `begin_resize_transaction` on the main thread.
        unsafe {
            let cls = objc2::class!(CATransaction);
            let _: () = objc2::msg_send![cls, commit];
            let _: () = objc2::msg_send![cls, flush];
        }
    }
}
