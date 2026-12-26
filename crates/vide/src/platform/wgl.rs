//! OpenGL for the app's window on Windows, through WGL itself.
//!
//! The first use of OpenGL loads the graphics driver, which takes longer than anything else at
//! the start. A modern context can also only be asked for while an older one is current, and
//! drivers take their time to delete that one again. A thread does both while the app gets
//! going, and lets the app have what it finds out as soon as possible.

use crate::crashlog;
use glow::HasContext;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::{CStr, c_int, c_void};
use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use std::{io, mem, ptr, thread};
use windows_sys::Win32::Foundation::{BOOL, HWND, PROC};
use windows_sys::Win32::Graphics::Gdi::{GetDC, HDC, ReleaseDC};
use windows_sys::Win32::Graphics::OpenGL::{
    ChoosePixelFormat, HGLRC, PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_SUPPORT_OPENGL,
    PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR, SetPixelFormat, SwapBuffers, wglCreateContext,
    wglDeleteContext, wglGetProcAddress, wglMakeCurrent,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
use windows_sys::w;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

/// 8 bits for each of red, green, blue and alpha, two buffers, and neither depth nor stencil.
const FORMAT: [c_int; 21] = [
    0x2010, 1, // WGL_SUPPORT_OPENGL_ARB
    0x2001, 1, // WGL_DRAW_TO_WINDOW_ARB
    0x2011, 1, // WGL_DOUBLE_BUFFER_ARB
    0x2013, 0x202B, // WGL_PIXEL_TYPE_ARB, WGL_TYPE_RGBA_ARB
    0x2015, 8, // WGL_RED_BITS_ARB
    0x2017, 8, // WGL_GREEN_BITS_ARB
    0x2019, 8, // WGL_BLUE_BITS_ARB
    0x201B, 8, // WGL_ALPHA_BITS_ARB
    0x2022, 0, // WGL_DEPTH_BITS_ARB
    0x2023, 0, // WGL_STENCIL_BITS_ARB
    0,
];
const SAMPLES: c_int = 0x2042; // WGL_SAMPLES_ARB
/// OpenGL 3.3 or newer, core profile.
const CONTEXT: [c_int; 7] = [
    0x2091, 3, // WGL_CONTEXT_MAJOR_VERSION_ARB
    0x2092, 3, // WGL_CONTEXT_MINOR_VERSION_ARB
    0x9126, 1, // WGL_CONTEXT_PROFILE_MASK_ARB, WGL_CONTEXT_CORE_PROFILE_BIT_ARB
    0,
];

type ChooseFormat =
    unsafe extern "system" fn(HDC, *const c_int, *const f32, u32, *mut c_int, *mut u32) -> BOOL;
type DescribeFormat =
    unsafe extern "system" fn(HDC, c_int, c_int, u32, *const c_int, *mut c_int) -> BOOL;
type CreateContext = unsafe extern "system" fn(HDC, HGLRC, *const c_int) -> HGLRC;
type SwapInterval = unsafe extern "system" fn(c_int) -> BOOL;

/// What the driver can do beyond plain WGL.
#[derive(Clone, Copy, Default)]
struct Extensions {
    choose_format: Option<ChooseFormat>,
    describe_format: Option<DescribeFormat>,
    create_context: Option<CreateContext>,
    swap_interval: Option<SwapInterval>,
}

impl Extensions {
    /// Safety: a context has to be current.
    unsafe fn look_up() -> Self {
        unsafe {
            let find = |name: &CStr| wglGetProcAddress(name.as_ptr().cast());
            Self {
                choose_format: mem::transmute::<PROC, Option<ChooseFormat>>(find(
                    c"wglChoosePixelFormatARB",
                )),
                describe_format: mem::transmute::<PROC, Option<DescribeFormat>>(find(
                    c"wglGetPixelFormatAttribivARB",
                )),
                create_context: mem::transmute::<PROC, Option<CreateContext>>(find(
                    c"wglCreateContextAttribsARB",
                )),
                swap_interval: mem::transmute::<PROC, Option<SwapInterval>>(find(
                    c"wglSwapIntervalEXT",
                )),
            }
        }
    }

    /// The first of the matching pixel formats with the fewest samples.
    unsafe fn format(&self, canvas: HDC) -> Option<c_int> {
        let (choose, describe) = (self.choose_format?, self.describe_format?);
        let mut formats = [0; 256];
        let mut found = 0;
        unsafe {
            choose(
                canvas,
                FORMAT.as_ptr(),
                ptr::null(),
                formats.len() as u32,
                formats.as_mut_ptr(),
                &mut found,
            );
        }
        let formats = &formats[..formats.len().min(found as usize)];
        formats.iter().copied().min_by_key(|format| {
            let mut samples = 0;
            unsafe { describe(canvas, *format, 0, 1, &SAMPLES, &mut samples) };
            samples
        })
    }
}

/// The graphics driver while it loads.
pub struct Driver {
    extensions: Receiver<Result<Extensions, String>>,
    compile: Sender<()>,
}

impl Driver {
    /// Call this once the event loop exists. It makes the process aware of the display's scale,
    /// which only works as long as there is no window.
    pub fn load() -> Self {
        let (ready, extensions) = channel();
        let (compile, go) = channel();
        let thread = thread::Builder::new().name("gl-driver".into());
        if let Err(e) = thread.spawn(move || help(&ready, &go)) {
            tracing::error!("could not start the thread that loads OpenGL: {e}");
        }
        Self {
            extensions,
            compile,
        }
    }

    pub fn create_window(
        self,
        event_loop: &ActiveEventLoop,
        look: WindowAttributes,
    ) -> (Window, Self) {
        let window = event_loop
            .create_window(look)
            .unwrap_or_else(|e| crashlog::fatal(format!("Could not create the window: {e}")));
        (window, self)
    }

    /// Waits until the driver has loaded.
    pub fn create_context(self, window: &Window) -> Context {
        let extensions = self
            .extensions
            .recv()
            .unwrap_or_else(|e| Err(e.to_string()));
        let window = match window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get() as HWND,
            _ => ptr::null_mut(),
        };
        extensions
            .and_then(|extensions| unsafe {
                Context::new(window, &extensions, Some(self.compile))
            })
            .unwrap_or_else(|e| {
                crashlog::fatal(format!(
                    "vide needs an OpenGL 3.2 (or newer) graphics driver, and none was found.\n\n{e}"
                ))
            })
    }
}

/// Loads the driver, and later also the part of it that mpv's first shader would wait for.
fn help(ready: &Sender<Result<Extensions, String>>, compile: &Receiver<()>) {
    unsafe {
        let window = CreateWindowExW(
            0,
            w!("STATIC"),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        let context = Context::new(window, &Extensions::default(), None);
        let _ = ready.send(match &context {
            Ok(_) => Ok(Extensions::look_up()),
            Err(e) => Err(e.clone()),
        });
        if context.is_ok() && compile.recv().is_ok() {
            compile_first_shader();
        }
        wglMakeCurrent(ptr::null_mut(), ptr::null_mut());
        DestroyWindow(window);
        // AMD's driver goes on preparing things after its first context. Deleting it before
        // they are done would keep the app from drawing for up to 0.1 s.
        thread::sleep(Duration::from_secs(3));
        drop(context);
    }
}

/// The compiler sets itself up for each version of the shader language it comes across, which
/// takes AMD's 60 ms for the newest one. That is the one mpv uses.
///
/// Safety: a context has to be current.
unsafe fn compile_first_shader() {
    unsafe {
        let gl = glow::Context::from_loader_function_cstr(address);
        if gl.version().major < 3 {
            return;
        }
        // Like "4.60" or "4.60 NVIDIA".
        let version = gl.get_parameter_string(glow::SHADING_LANGUAGE_VERSION);
        let version = version.split(' ').next().unwrap_or_default();
        if let Ok(shader) = gl.create_shader(glow::VERTEX_SHADER) {
            let version = version.replace('.', "");
            let text = format!("#version {version}\nvoid main() {{ gl_Position = vec4(1.0); }}\n");
            gl.shader_source(shader, &text);
            gl.compile_shader(shader);
            // Drivers may put off the work until someone asks for the outcome.
            gl.get_shader_compile_status(shader);
            gl.delete_shader(shader);
        }
    }
}

fn address(name: &CStr) -> *const c_void {
    unsafe {
        let name = name.as_ptr().cast();
        // The driver's own function, or one of the few that Windows itself has.
        match wglGetProcAddress(name) {
            Some(function) => function as *const c_void,
            None => GetProcAddress(GetModuleHandleW(w!("opengl32.dll")), name)
                .map_or(ptr::null(), |function| function as *const c_void),
        }
    }
}

/// A window's context, current on the thread that made it.
pub struct Context {
    window: HWND,
    canvas: HDC,
    handle: HGLRC,
    /// Lets the thread go on that loaded the driver.
    compile: Option<Sender<()>>,
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            wglMakeCurrent(ptr::null_mut(), ptr::null_mut());
            wglDeleteContext(self.handle);
            ReleaseDC(self.window, self.canvas);
        }
    }
}

impl Context {
    /// Safety: `window` has to belong to this thread.
    unsafe fn new(
        window: HWND,
        extensions: &Extensions,
        compile: Option<Sender<()>>,
    ) -> Result<Self, String> {
        let plain = PIXELFORMATDESCRIPTOR {
            nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 24,
            cAlphaBits: 8,
            ..unsafe { mem::zeroed() }
        };
        let failed = |what: &str| Err(format!("{what}: {}", io::Error::last_os_error()));
        unsafe {
            let mut this = Self {
                window,
                canvas: GetDC(window),
                handle: ptr::null_mut(),
                compile,
            };
            let format = extensions
                .format(this.canvas)
                .unwrap_or_else(|| ChoosePixelFormat(this.canvas, &plain));
            if SetPixelFormat(this.canvas, format, &plain) == 0 {
                return failed("Could not set up the window for OpenGL");
            }
            this.handle = match extensions.create_context {
                Some(create) => create(this.canvas, ptr::null_mut(), CONTEXT.as_ptr()),
                None => wglCreateContext(this.canvas),
            };
            if this.handle.is_null() {
                return failed("Could not create an OpenGL context");
            }
            if wglMakeCurrent(this.canvas, this.handle) == 0 {
                return failed("Could not activate the OpenGL context");
            }
            if let Some(set) = extensions.swap_interval {
                set(1);
            }
            Ok(this)
        }
    }

    /// Finds OpenGL's functions, also after this context is gone.
    pub fn loader(&self) -> impl Fn(&CStr) -> *const c_void + Send + Sync + use<> {
        address
    }

    /// Get the shader compiler ready for mpv, in the background. Only one thread can compile at
    /// a time, so this comes after the app's own shaders.
    pub fn compile_ahead(&self) {
        if let Some(compile) = &self.compile {
            let _ = compile.send(());
        }
    }

    /// The buffers follow the window by themselves.
    pub fn resize(&self, _width: NonZeroU32, _height: NonZeroU32) {}

    pub fn swap(&self) {
        unsafe { SwapBuffers(self.canvas) };
        super::DRAWN.store(true, Ordering::Relaxed);
    }
}
