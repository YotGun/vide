//! macOS (AppKit) integration for the borderless vide window.
//!
//! winit covers most of the window, but three things vide needs on macOS are missing or
//! behave differently from Windows:
//! - `drag_resize_window` is not implemented, so edge resizing of the borderless window is
//!   done here by tracking the pointer in screen space and setting the `NSWindow` frame,
//!   applying the same aspect-lock rules as the Win32 `WM_SIZING` hook.
//! - Files opened from Finder (double-click, "Open With", dropping on the Dock icon) arrive
//!   as `application:openURLs:` on the app delegate, never as argv.
//! - Cmd+Q from the app menu calls `-[NSApplication terminate:]`, which would exit without
//!   vide's shutdown path (resume-position save). It is turned into a normal close request.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::sel;
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply, NSEvent, NSView, NSWindow};
use objc2_foundation::{MainThreadMarker, NSArray, NSPoint, NSRect, NSSize, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{ResizeDirection, Window};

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
// Edge resizing
// ---------------------------------------------------------------------------------------------

/// An in-progress edge/corner resize of the borderless window, in Cocoa screen points
/// (origin bottom-left, y grows upward).
#[derive(Debug, Clone, Copy)]
pub struct EdgeResize {
    dir: ResizeDirection,
    frame0: NSRect,
    mouse0: NSPoint,
}

impl EdgeResize {
    pub fn begin(window: &Window, dir: ResizeDirection) -> Option<Self> {
        let w = ns_window(window)?;
        Some(Self {
            dir,
            frame0: w.frame(),
            // SAFETY: plain class getter, main thread.
            mouse0: unsafe { NSEvent::mouseLocation() },
        })
    }

    /// Apply the current pointer position. `aspect` is the locked width/height ratio (if any);
    /// `min` is the minimum content size in points.
    pub fn update(&self, window: &Window, aspect: Option<f64>, min: (f64, f64)) {
        let Some(w) = ns_window(window) else {
            return;
        };
        let m = unsafe { NSEvent::mouseLocation() };
        let dx = m.x - self.mouse0.x;
        let dy = m.y - self.mouse0.y;
        let f = self.frame0;
        let (x0, y0, w0, h0) = (f.origin.x, f.origin.y, f.size.width, f.size.height);
        let top0 = y0 + h0;
        let right0 = x0 + w0;

        use ResizeDirection as D;
        let grows_w = match self.dir {
            D::East | D::NorthEast | D::SouthEast => dx,
            D::West | D::NorthWest | D::SouthWest => -dx,
            _ => 0.0,
        };
        let grows_h = match self.dir {
            D::North | D::NorthEast | D::NorthWest => dy,
            D::South | D::SouthEast | D::SouthWest => -dy,
            _ => 0.0,
        };
        let mut nw = w0 + grows_w;
        let mut nh = h0 + grows_h;

        match aspect.filter(|r| *r > 0.1) {
            Some(ratio) => {
                // Same rules as the Win32 WM_SIZING hook: horizontal edges drive the height,
                // vertical edges drive the width, corners project onto (ratio, 1).
                let min_h = min.1.max(min.0 / ratio);
                match self.dir {
                    D::East | D::West => {
                        nw = nw.max(min_h * ratio);
                        nh = nw / ratio;
                    }
                    D::North | D::South => {
                        nh = nh.max(min_h);
                        nw = nh * ratio;
                    }
                    _ => {
                        let s = ((nw * ratio + nh) / (ratio * ratio + 1.0)).max(min_h);
                        nh = s;
                        nw = s * ratio;
                    }
                }
            }
            None => {
                nw = nw.max(min.0);
                nh = nh.max(min.1);
            }
        }
        nw = nw.round();
        nh = nh.round();

        // Anchor the edges that are not being dragged. Win32 keeps the top-left fixed for the
        // edge that doesn't move, so a pure left/right drag grows downward and a pure
        // top/bottom drag grows rightward.
        let x = match self.dir {
            D::West | D::NorthWest | D::SouthWest => right0 - nw,
            _ => x0,
        };
        let y = match self.dir {
            // Bottom edge fixed while dragging the top edge or a top corner.
            D::North | D::NorthEast | D::NorthWest => y0,
            // Otherwise the top edge stays put.
            _ => top0 - nh,
        };

        let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(nw, nh));
        if rect != w.frame() {
            w.setFrame_display(rect, true);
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
            quit();
            NSApplicationTerminateReply::NSTerminateCancel
        }
        None => NSApplicationTerminateReply::NSTerminateNow,
    }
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

/// The window frame in Cocoa screen points: (x, y, width, height), y measured from the bottom.
pub fn frame(window: &Window) -> Option<(f64, f64, f64, f64)> {
    let f = ns_window(window)?.frame();
    Some((f.origin.x, f.origin.y, f.size.width, f.size.height))
}

/// Set the window frame in Cocoa screen points in one AppKit call (no separate move + resize,
/// which would jitter mid-animation).
pub fn set_frame(window: &Window, x: f64, y: f64, w: f64, h: f64) {
    if let Some(win) = ns_window(window) {
        win.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), true);
    }
}
