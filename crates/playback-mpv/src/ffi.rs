#![allow(non_camel_case_types, dead_code)]

use libloading::Library;
use std::ffi::{CStr, c_char, c_double, c_int, c_ulong, c_void};
use std::path::Path;

pub enum mpv_handle {}
pub enum mpv_render_context {}

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_GET_PROPERTY_REPLY: c_int = 3;
pub const MPV_EVENT_COMMAND_REPLY: c_int = 5;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;

pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
pub const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
pub const MPV_RENDER_PARAM_X11_DISPLAY: c_int = 8;
pub const MPV_RENDER_PARAM_WL_DISPLAY: c_int = 9;
pub const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub const MPV_RENDER_PARAM_SKIP_RENDERING: c_int = 13;

pub const MPV_RENDER_PARAM_SW_SIZE: c_int = 17;
pub const MPV_RENDER_PARAM_SW_FORMAT: c_int = 18;
pub const MPV_RENDER_PARAM_SW_STRIDE: c_int = 19;
pub const MPV_RENDER_PARAM_SW_POINTER: c_int = 20;
pub const MPV_RENDER_PARAM_NEXT_FRAME_INFO: c_int = 11;
pub const MPV_RENDER_UPDATE_FRAME: u64 = 1;
pub const MPV_RENDER_FRAME_INFO_PRESENT: u64 = 1;
pub const MPV_RENDER_FRAME_INFO_REDRAW: u64 = 2;
pub const MPV_RENDER_FRAME_INFO_REPEAT: u64 = 4;

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_start_file {
    pub playlist_entry_id: i64,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
}

#[repr(C)]
pub struct mpv_render_param {
    pub type_: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_render_frame_info {
    pub flags: u64,
    pub target_time: i64,
}

pub type MpvGetProcAddressFn =
    unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void;

#[repr(C)]
pub struct mpv_opengl_init_params {
    pub get_proc_address: Option<MpvGetProcAddressFn>,
    pub get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
pub struct mpv_opengl_fbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
    pub internal_format: c_int,
}

pub type MpvRenderUpdateFn = unsafe extern "C" fn(cb_ctx: *mut c_void);

pub struct MpvApi {
    _lib: Library,
    pub client_api_version: unsafe extern "C" fn() -> c_ulong,
    pub error_string: unsafe extern "C" fn(error: c_int) -> *const c_char,
    pub free: unsafe extern "C" fn(data: *mut c_void),
    pub create: unsafe extern "C" fn() -> *mut mpv_handle,
    pub initialize: unsafe extern "C" fn(ctx: *mut mpv_handle) -> c_int,
    pub terminate_destroy: unsafe extern "C" fn(ctx: *mut mpv_handle),
    pub set_option_string: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        data: *const c_char,
    ) -> c_int,
    pub command: unsafe extern "C" fn(ctx: *mut mpv_handle, args: *const *const c_char) -> c_int,
    pub command_async: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        reply_userdata: u64,
        args: *const *const c_char,
    ) -> c_int,
    pub set_property: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        format: c_int,
        data: *mut c_void,
    ) -> c_int,
    pub set_property_string: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        data: *const c_char,
    ) -> c_int,
    pub get_property_string:
        unsafe extern "C" fn(ctx: *mut mpv_handle, name: *const c_char) -> *mut c_char,
    pub get_property: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        format: c_int,
        data: *mut c_void,
    ) -> c_int,
    pub get_property_async: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        reply_userdata: u64,
        name: *const c_char,
        format: c_int,
    ) -> c_int,
    pub observe_property: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        reply_userdata: u64,
        name: *const c_char,
        format: c_int,
    ) -> c_int,
    pub wait_event: unsafe extern "C" fn(ctx: *mut mpv_handle, timeout: c_double) -> *mut mpv_event,
    pub wakeup: unsafe extern "C" fn(ctx: *mut mpv_handle),
    pub set_wakeup_callback: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        callback: Option<MpvRenderUpdateFn>,
        callback_ctx: *mut c_void,
    ),
    pub render_context_create: unsafe extern "C" fn(
        res: *mut *mut mpv_render_context,
        mpv: *mut mpv_handle,
        params: *mut mpv_render_param,
    ) -> c_int,
    pub render_context_set_update_callback: unsafe extern "C" fn(
        ctx: *mut mpv_render_context,
        callback: Option<MpvRenderUpdateFn>,
        callback_ctx: *mut c_void,
    ),
    pub render_context_update: unsafe extern "C" fn(ctx: *mut mpv_render_context) -> u64,
    pub render_context_get_info:
        unsafe extern "C" fn(ctx: *mut mpv_render_context, param: mpv_render_param) -> c_int,
    pub render_context_render:
        unsafe extern "C" fn(ctx: *mut mpv_render_context, params: *mut mpv_render_param) -> c_int,
    pub render_context_report_swap: unsafe extern "C" fn(ctx: *mut mpv_render_context),
    pub render_context_free: unsafe extern "C" fn(ctx: *mut mpv_render_context),
}

unsafe impl Send for MpvApi {}
unsafe impl Sync for MpvApi {}

impl MpvApi {
    pub fn load(path: &Path) -> Result<Self, String> {
        unsafe {
            let lib = Library::new(path)
                .map_err(|e| format!("failed to load libmpv from {}: {e}", path.display()))?;

            macro_rules! sym {
                ($name:literal) => {
                    *lib.get($name).map_err(|e| {
                        format!("missing symbol {}: {e}", String::from_utf8_lossy($name))
                    })?
                };
            }

            Ok(Self {
                client_api_version: sym!(b"mpv_client_api_version\0"),
                error_string: sym!(b"mpv_error_string\0"),
                free: sym!(b"mpv_free\0"),
                create: sym!(b"mpv_create\0"),
                initialize: sym!(b"mpv_initialize\0"),
                terminate_destroy: sym!(b"mpv_terminate_destroy\0"),
                set_option_string: sym!(b"mpv_set_option_string\0"),
                command: sym!(b"mpv_command\0"),
                command_async: sym!(b"mpv_command_async\0"),
                set_property: sym!(b"mpv_set_property\0"),
                set_property_string: sym!(b"mpv_set_property_string\0"),
                get_property_string: sym!(b"mpv_get_property_string\0"),
                get_property: sym!(b"mpv_get_property\0"),
                get_property_async: sym!(b"mpv_get_property_async\0"),
                observe_property: sym!(b"mpv_observe_property\0"),
                wait_event: sym!(b"mpv_wait_event\0"),
                wakeup: sym!(b"mpv_wakeup\0"),
                set_wakeup_callback: sym!(b"mpv_set_wakeup_callback\0"),
                render_context_create: sym!(b"mpv_render_context_create\0"),
                render_context_set_update_callback: sym!(
                    b"mpv_render_context_set_update_callback\0"
                ),
                render_context_update: sym!(b"mpv_render_context_update\0"),
                render_context_get_info: sym!(b"mpv_render_context_get_info\0"),
                render_context_render: sym!(b"mpv_render_context_render\0"),
                render_context_report_swap: sym!(b"mpv_render_context_report_swap\0"),
                render_context_free: sym!(b"mpv_render_context_free\0"),
                _lib: lib,
            })
        }
    }

    pub fn err_str(&self, code: c_int) -> String {
        unsafe {
            let p = (self.error_string)(code);
            if p.is_null() {
                format!("mpv error {code}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}
