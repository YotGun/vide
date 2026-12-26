//! OpenGL for the app's window on Linux and macOS.

use crate::crashlog;
use glutin::config::{Config, ConfigTemplateBuilder, GlConfig};
use glutin::context::{ContextAttributesBuilder, NotCurrentGlContext, PossiblyCurrentContext};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::surface::{GlSurface, Surface, SwapInterval, WindowSurface};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use std::ffi::{CStr, c_void};
use std::num::NonZeroU32;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

/// The graphics driver. It loads fast enough here not to need a head start.
pub struct Driver;

impl Driver {
    pub fn load() -> Self {
        Self
    }

    pub fn create_window(
        self,
        event_loop: &ActiveEventLoop,
        look: WindowAttributes,
    ) -> (Window, Setup) {
        let template = ConfigTemplateBuilder::new()
            .with_alpha_size(8)
            .with_depth_size(0)
            .with_stencil_size(0);

        let display_builder = DisplayBuilder::new().with_window_attributes(Some(look));
        let (window, config) = display_builder
            .build(event_loop, template, |configs| {
                configs
                    .reduce(|accum, config| {
                        if config.num_samples() < accum.num_samples() {
                            config
                        } else {
                            accum
                        }
                    })
                    .unwrap_or_else(|| crashlog::fatal("vide needs an OpenGL 3.2 (or newer) graphics driver, and none was found."))
            })
            .unwrap_or_else(|e| crashlog::fatal(format!("vide needs an OpenGL 3.2 (or newer) graphics driver, and none was found.\n\nCould not create the window: {e}")));
        let window = window.unwrap_or_else(|| crashlog::fatal("Could not create the window."));
        (window, Setup(config))
    }
}

/// A window that is ready for its context.
pub struct Setup(Config);

impl Setup {
    pub fn create_context(self, window: &Window) -> Context {
        let Self(config) = self;
        let raw_window_handle = window.window_handle().ok().map(|h| h.as_raw());
        let display = config.display();

        let context_attrs = ContextAttributesBuilder::new().build(raw_window_handle);
        let not_current_ctx = unsafe {
            display
                .create_context(&config, &context_attrs)
                .unwrap_or_else(|e| crashlog::fatal(format!("vide needs an OpenGL 3.2 (or newer) graphics driver.\n\nCould not create an OpenGL context: {e}")))
        };

        let surface_attrs = window
            .build_surface_attributes(Default::default())
            .unwrap_or_else(|e| {
                crashlog::fatal(format!("Could not set up the window surface: {e}"))
            });
        let surface = unsafe {
            display
                .create_window_surface(&config, &surface_attrs)
                .unwrap_or_else(|e| crashlog::fatal(format!("vide needs an OpenGL 3.2 (or newer) graphics driver.\n\nCould not create an OpenGL surface: {e}")))
        };

        let context = not_current_ctx
            .make_current(&surface)
            .unwrap_or_else(|e| crashlog::fatal(format!("vide needs an OpenGL 3.2 (or newer) graphics driver.\n\nCould not activate the OpenGL context: {e}")));

        let _ =
            surface.set_swap_interval(&context, SwapInterval::Wait(NonZeroU32::new(1).unwrap()));
        Context { surface, context }
    }
}

/// The window's context, current on the thread that made it.
pub struct Context {
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
}

impl Context {
    /// Finds OpenGL's functions, also after this context is gone.
    pub fn loader(&self) -> impl Fn(&CStr) -> *const c_void + Send + Sync + use<> {
        let display = self.context.display();
        move |name| display.get_proc_address(name)
    }

    /// The shader compilers here are ready without preparation.
    pub fn compile_ahead(&self) {}

    pub fn resize(&self, width: NonZeroU32, height: NonZeroU32) {
        self.surface.resize(&self.context, width, height);
    }

    pub fn swap(&self) {
        let _ = self.surface.swap_buffers(&self.context);
    }
}
