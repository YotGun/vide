//! Paused, video-only software renderer. Owned exclusively by the preview thread.
use crate::{
    backend::{get_prop_string, set_opt},
    ffi::*,
};
use std::{
    ffi::CString,
    path::Path,
    ptr,
    time::{Duration, Instant},
};

const W: usize = 168;
const H: usize = 96;
const STRIDE: usize = (W * 4).next_multiple_of(64);
#[repr(align(64))]
struct Surface([u8; STRIDE * H]);

pub struct PreviewDecoder {
    api: MpvApi,
    handle: *mut mpv_handle,
    render: *mut mpv_render_context,
}

pub struct PreviewImage {
    pub rgb: Vec<u8>,
    pub size: [usize; 2],
    pub position: f64,
}

impl Drop for PreviewDecoder {
    fn drop(&mut self) {
        // Neither pointer escapes this thread. The library outlives both handles.
        unsafe {
            if !self.render.is_null() {
                (self.api.render_context_free)(self.render);
            }
            (self.api.terminate_destroy)(self.handle);
        }
    }
}

impl PreviewDecoder {
    pub fn open(library: &Path, file: &Path) -> Result<Self, String> {
        let api = MpvApi::load(library)?;
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("Preview decoder unavailable".into());
        }
        let mut this = Self {
            api,
            handle,
            render: ptr::null_mut(),
        };
        for (name, value) in [
            ("vo", "libmpv"),
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("pause", "yes"),
            ("keep-open", "yes"),
            ("audio", "no"),
            ("sub", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
            ("audio-display", "no"),
            ("hwdec", "no"),
            ("vd-lavc-threads", "2"),
            ("cache", "no"),
            ("demuxer-max-bytes", "2MiB"),
            ("demuxer-readahead-secs", "0"),
            ("rebase-start-time", "yes"),
            ("sws-fast", "yes"),
            ("hr-seek-framedrop", "yes"),
            ("hr-seek-demuxer-offset", "0"),
            ("resume-playback", "no"),
        ] {
            set_opt(&this.api, handle, name, value);
        }
        this.check(unsafe { (this.api.initialize)(handle) })?;
        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_API_TYPE,
                data: c"sw".as_ptr().cast_mut().cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        let rc = unsafe {
            (this.api.render_context_create)(&mut this.render, handle, params.as_mut_ptr())
        };
        this.check(rc)?;
        this.request(
            &["loadfile", &file.to_string_lossy(), "replace"],
            MPV_EVENT_FILE_LOADED,
            || true,
        )?;
        Ok(this)
    }

    fn check(&self, rc: i32) -> Result<(), String> {
        if rc < 0 {
            Err(self.api.err_str(rc))
        } else {
            Ok(())
        }
    }

    fn request(
        &self,
        args: &[&str],
        expected: i32,
        keep: impl Fn() -> bool,
    ) -> Result<bool, String> {
        let args = args
            .iter()
            .map(|a| CString::new(*a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut ptrs: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(ptr::null());
        self.check(unsafe { (self.api.command_async)(self.handle, 1, ptrs.as_ptr()) })?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut started = false;
        loop {
            // Consume this command's SEEK event before superseding it. The next
            // command ignores older playback restarts until it sees its own SEEK.
            if started && !keep() {
                return Ok(false);
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Err("Preview decoder timed out".into());
            }
            if unsafe { (self.api.render_context_update)(self.render) } & MPV_RENDER_UPDATE_FRAME
                != 0
            {
                // Consume pending frames so mpv can signal playback restart.
                self.render_frame(&mut Surface([0; STRIDE * H]))?;
            }
            let event =
                unsafe { &*(self.api.wait_event)(self.handle, wait.as_secs_f64().min(0.002)) };
            if event.error < 0 {
                return Err(self.api.err_str(event.error));
            }
            match event.event_id {
                MPV_EVENT_END_FILE | MPV_EVENT_SHUTDOWN => return Err("No video frame".into()),
                id if id == expected => started = true,
                MPV_EVENT_PLAYBACK_RESTART if started => return Ok(true),
                _ => {}
            }
        }
    }

    pub fn seek(&self, seconds: f64, exact: bool) -> Result<PreviewImage, String> {
        self.seek_while(seconds, exact, || true)?
            .ok_or_else(|| "Seek cancelled".into())
    }

    pub fn seek_while(
        &self,
        seconds: f64,
        exact: bool,
        keep: impl Fn() -> bool,
    ) -> Result<Option<PreviewImage>, String> {
        let mode = if exact {
            "absolute+exact"
        } else {
            "absolute+keyframes"
        };
        if !self.request(
            &["seek", &format!("{:.6}", seconds.max(0.)), mode],
            MPV_EVENT_SEEK,
            keep,
        )? {
            return Ok(None);
        }
        let position = get_prop_string(&self.api, self.handle, "time-pos")
            .and_then(|p| p.parse::<f64>().ok())
            .ok_or("No video timestamp")?;
        self.image(position).map(Some)
    }

    fn render_frame(&self, pixels: &mut Surface) -> Result<(), String> {
        let mut size = [W as i32, H as i32];
        let mut stride = STRIDE;
        let mut block = 0i32;
        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr().cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_SW_FORMAT,
                data: c"rgb0".as_ptr().cast_mut().cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_SW_STRIDE,
                data: (&raw mut stride).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_SW_POINTER,
                data: pixels.0.as_mut_ptr().cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&raw mut block).cast(),
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // All backing allocations remain live through the synchronous render.
        unsafe {
            (self.api.render_context_update)(self.render);
            self.check((self.api.render_context_render)(
                self.render,
                params.as_mut_ptr(),
            ))?;
        }
        Ok(())
    }

    fn image(&self, position: f64) -> Result<PreviewImage, String> {
        let mut pixels = Surface([0; STRIDE * H]);
        self.render_frame(&mut pixels)?;
        let mut rgb = Vec::with_capacity(W * H * 3);
        for row in pixels.0.as_chunks::<STRIDE>().0 {
            for pixel in row[..W * 4].as_chunks::<4>().0 {
                rgb.extend_from_slice(&pixel[..3]);
            }
        }
        Ok(PreviewImage {
            rgb,
            size: [W, H],
            position,
        })
    }
}
