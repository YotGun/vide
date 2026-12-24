//! Paused, video-only software renderer. Owned exclusively by the preview thread.
use crate::{
    backend::{get_prop_string, set_opt},
    ffi::*,
};
use std::{
    ffi::{CString, c_void},
    path::Path,
    ptr,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

const W: usize = 168;
const H: usize = 96;
const STRIDE: usize = (W * 4).next_multiple_of(64);
/// Playback positions closer than this are the same frame.
const SAME: f64 = 0.002;
const PAUSE_REPLY: u64 = 2;

/// Scale before the picture is copied to the renderer. Averaging keeps detail
/// at this size, and a 4K strip decodes twice as fast. `turn` is clockwise.
fn filter(turn: u32) -> String {
    let (w, h, turned) = match turn {
        90 => (H, W, ",transpose=clock"),
        180 => (W, H, ",hflip,vflip"),
        270 => (H, W, ",transpose=cclock"),
        _ => (W, H, ""),
    };
    format!(
        "lavfi=[scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=area{turned}]"
    )
}

#[repr(align(64))]
struct Surface([u8; STRIDE * H]);

/// Raised by mpv from its own threads when an event or a picture is waiting.
#[derive(Default)]
struct Signal {
    raised: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    unsafe extern "C" fn raise(signal: *mut c_void) {
        let signal = unsafe { &*signal.cast::<Self>() };
        *signal.raised.lock().unwrap_or_else(|e| e.into_inner()) = true;
        signal.changed.notify_one();
    }

    fn wait(&self, limit: Duration) {
        let raised = self.raised.lock().unwrap_or_else(|e| e.into_inner());
        let (mut raised, _) = self
            .changed
            .wait_timeout_while(raised, limit, |raised| !*raised)
            .unwrap_or_else(|e| e.into_inner());
        *raised = false;
    }
}

pub struct PreviewDecoder {
    api: MpvApi,
    handle: *mut mpv_handle,
    render: *mut mpv_render_context,
    // Outlives both handles, which are freed in `drop` before the fields.
    signal: Box<Signal>,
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
    pub fn open(library: &Path, file: &Path, hardware: bool) -> Result<Self, String> {
        let this = Self::open_turned(library, file, hardware, 0)?;
        // mpv says how a phone held the camera only once the file is open.
        match get_prop_string(
            &this.api,
            this.handle,
            "current-tracks/video/demux-rotation",
        )
        .and_then(|r| r.parse().ok())
        {
            Some(turn @ (90 | 180 | 270)) => {
                drop(this);
                Self::open_turned(library, file, hardware, turn)
            }
            _ => Ok(this),
        }
    }

    fn open_turned(library: &Path, file: &Path, hardware: bool, turn: u32) -> Result<Self, String> {
        let api = MpvApi::load(library)?;
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("Preview decoder unavailable".into());
        }
        let mut this = Self {
            api,
            handle,
            render: ptr::null_mut(),
            signal: Box::default(),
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
            ("hwdec", if hardware { "auto-copy-safe" } else { "no" }),
            // Only used without a hardware decoder.
            ("vd-lavc-threads", "4"),
            ("vf", &filter(turn)),
            // mpv 0.37 and older leave turning to the software renderer, which
            // can't, and abort the whole program.
            ("video-rotate", "no"),
            // `play` takes every frame as soon as it is decoded.
            ("untimed", "yes"),
            ("framedrop", "no"),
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
        let signal = (&raw const *this.signal).cast_mut().cast();
        unsafe {
            (this.api.set_wakeup_callback)(handle, Some(Signal::raise), signal);
            (this.api.render_context_set_update_callback)(this.render, Some(Signal::raise), signal);
        }
        this.request(
            &["loadfile", &file.to_string_lossy(), "replace"],
            MPV_EVENT_FILE_LOADED,
            || true,
        )?;
        Ok(this)
    }

    /// Whether decoding dominates the cost of a picture, as it does above 1440p.
    pub fn is_large(&self) -> bool {
        let side = |name| {
            get_prop_string(&self.api, self.handle, name)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
        };
        side("width") * side("height") > 2560 * 1440
    }

    fn check(&self, rc: i32) -> Result<(), String> {
        if rc < 0 {
            Err(self.api.err_str(rc))
        } else {
            Ok(())
        }
    }

    fn send(&self, args: &[&str], reply: u64) -> Result<(), String> {
        let args = args
            .iter()
            .map(|a| CString::new(*a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut ptrs: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(ptr::null());
        self.check(unsafe { (self.api.command_async)(self.handle, reply, ptrs.as_ptr()) })
    }

    /// The next waiting event as its id and reply id, without blocking.
    fn event(&self) -> Result<Option<(i32, u64)>, String> {
        let event = unsafe { &*(self.api.wait_event)(self.handle, 0.) };
        if event.error < 0 {
            return Err(self.api.err_str(event.error));
        }
        match event.event_id {
            MPV_EVENT_NONE => Ok(None),
            MPV_EVENT_END_FILE | MPV_EVENT_SHUTDOWN => Err("No video frame".into()),
            id => Ok(Some((id, event.reply_userdata))),
        }
    }

    fn position(&self) -> Result<f64, String> {
        get_prop_string(&self.api, self.handle, "time-pos")
            .and_then(|p| p.parse::<f64>().ok())
            .ok_or_else(|| "No video timestamp".into())
    }

    fn request(
        &self,
        args: &[&str],
        expected: i32,
        keep: impl Fn() -> bool,
    ) -> Result<bool, String> {
        self.send(args, 1)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut started = false;
        loop {
            // Consume pending frames so mpv can signal playback restart.
            self.next_frame(&mut Surface([0; STRIDE * H]))?;
            while let Some((id, _)) = self.event()? {
                match id {
                    id if id == expected => started = true,
                    MPV_EVENT_PLAYBACK_RESTART if started => return Ok(true),
                    _ => {}
                }
            }
            // Consume this command's SEEK event before superseding it. The next
            // command ignores older playback restarts until it sees its own SEEK.
            if started && !keep() {
                return Ok(false);
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Err("Preview decoder timed out".into());
            }
            self.signal.wait(wait.min(Duration::from_millis(2)));
        }
    }

    /// Draw the picture mpv is holding, if any. True when it is a new frame
    /// rather than the current one drawn again. A frame that was held back by
    /// pausing is also marked as a redraw, so then the pixels decide.
    fn next_frame(&self, pixels: &mut Surface) -> Result<bool, String> {
        let mut info = mpv_render_frame_info {
            flags: 0,
            target_time: 0,
        };
        unsafe {
            if (self.api.render_context_update)(self.render) & MPV_RENDER_UPDATE_FRAME == 0 {
                return Ok(false);
            }
            self.check((self.api.render_context_get_info)(
                self.render,
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_NEXT_FRAME_INFO,
                    data: (&raw mut info).cast(),
                },
            ))?;
        }
        let again = info.flags & (MPV_RENDER_FRAME_INFO_REDRAW | MPV_RENDER_FRAME_INFO_REPEAT) != 0;
        let before = if again { Some(pixels.0) } else { None };
        self.render_frame(pixels)?;
        Ok(info.flags & MPV_RENDER_FRAME_INFO_PRESENT != 0
            && before.is_none_or(|before| before != pixels.0))
    }

    /// Decode onwards from the frame of the last seek and hand every following
    /// frame to `each`, until that returns false or `limit` frames have passed.
    /// `at` gives the position of the nth frame after the seek.
    ///
    /// mpv does not say which frame a picture belongs to, so the frames are
    /// counted, and the count is checked against mpv's position once it has
    /// stopped. An error means that none of the pictures can be trusted.
    pub fn play(
        &self,
        limit: usize,
        at: impl Fn(usize) -> Option<f64>,
        mut each: impl FnMut(usize, PreviewImage) -> bool,
    ) -> Result<usize, String> {
        const STALL: Duration = Duration::from_millis(500);
        const SETTLE: Duration = Duration::from_millis(4);
        let mut taken = 0;
        let mut pixels = Surface([0; STRIDE * H]);
        // Start from the current picture, to tell it from a new one.
        self.render_frame(&mut pixels)?;
        let mut take = |taken: &mut usize| -> Result<Option<bool>, String> {
            if !self.next_frame(&mut pixels)? {
                return Ok(None);
            }
            let n = *taken;
            *taken += 1;
            Ok(Some(match at(n) {
                Some(position) => each(n, copy(&pixels, position)),
                None => false,
            }))
        };
        self.send(&["set", "pause", "no"], 0)?;
        let mut last = Instant::now();
        while taken < limit && last.elapsed() < STALL {
            self.signal.wait(Duration::from_millis(20));
            while self.event()?.is_some() {}
            match take(&mut taken)? {
                Some(true) => last = Instant::now(),
                Some(false) => break,
                None => {}
            }
        }
        self.send(&["set", "pause", "yes"], PAUSE_REPLY)?;
        let deadline = Instant::now() + STALL;
        let mut paused = false;
        let mut quiet = Instant::now();
        loop {
            self.signal.wait(Duration::from_millis(2));
            while let Some(event) = self.event()? {
                if event == (MPV_EVENT_COMMAND_REPLY, PAUSE_REPLY) {
                    paused = true;
                    quiet = Instant::now();
                }
            }
            if take(&mut taken)?.is_some() {
                quiet = Instant::now();
            }
            let late = Instant::now() > deadline;
            if !late && (!paused || quiet.elapsed() < SETTLE) {
                continue;
            }
            // mpv's position covers a frame that is still on its way here.
            let position = self.position()?;
            let shown = (0..taken + 4)
                .rev()
                .find(|&n| at(n).is_some_and(|t| (t - position).abs() < SAME))
                .map_or(0, |n| n + 1);
            if paused && taken == shown {
                return Ok(taken);
            }
            if late || taken > shown {
                return Err(format!("Expected {shown} preview frames, got {taken}"));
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
        let position = self.position()?;
        let mut pixels = Surface([0; STRIDE * H]);
        self.render_frame(&mut pixels)?;
        Ok(Some(copy(&pixels, position)))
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
}

fn copy(pixels: &Surface, position: f64) -> PreviewImage {
    let mut rgb = Vec::with_capacity(W * H * 3);
    for row in pixels.0.as_chunks::<STRIDE>().0 {
        for pixel in row[..W * 4].as_chunks::<4>().0 {
            rgb.extend_from_slice(&pixel[..3]);
        }
    }
    PreviewImage {
        rgb,
        size: [W, H],
        position,
    }
}
