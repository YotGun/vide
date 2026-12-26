//! Decodes, draws and keeps the pictures `state::stills` asks for.
use crate::{
    VideoFbo,
    state::{AppState, Run, Still},
};
use playback_mpv::{FrameSource, Look, Progress, Target};
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Video memory for full pictures, and the most that are of use.
const BUDGET: usize = 320 << 20;
const MOST: usize = 48;
/// Pixels of a small picture. All of them together take about 260 MB.
const SMALL: f64 = 960.0 * 540.0;
/// Decoder and pictures go after this long without use.
const KEEP: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct StillStore {
    source: Option<FrameSource>,
    /// There is no second player to be had; don't ask again.
    unavailable: bool,
    open: Option<(PathBuf, Look)>,
    epoch: u64,
    size: (i32, i32),
    full: Pictures,
    small: Pictures,
    caught: Option<VideoFbo>,
    run: Option<Run>,
    /// The frame its decoding began with.
    first: usize,
    /// Pictures of the run that are not drawn yet or can't be trusted yet, by frame.
    drawing: Vec<(usize, VideoFbo)>,
    unused_since: Option<Instant>,
    last_drag: Option<Instant>,
}

/// Pictures of one size by frame, and buffers to draw more in.
#[derive(Default)]
struct Pictures {
    kept: HashMap<usize, VideoFbo>,
    spare: Vec<VideoFbo>,
}

impl Pictures {
    fn take(&mut self, gl: &glow::Context, (w, h): (i32, i32)) -> VideoFbo {
        let mut picture = self.spare.pop().unwrap_or_else(|| VideoFbo::new(gl));
        picture.ensure_size(gl, w, h);
        picture
    }

    fn keep(&mut self, frame: usize, mut picture: VideoFbo) {
        picture.valid = true;
        self.spare.extend(self.kept.insert(frame, picture));
    }

    fn retain(&mut self, wanted: impl Fn(usize) -> bool) {
        let gone = self.kept.extract_if(|frame, _| !wanted(*frame));
        self.spare.extend(gone.map(|(_, picture)| picture));
    }

    fn destroy(&mut self, gl: &glow::Context) {
        self.retain(|_| false);
        for old in self.spare.drain(..) {
            old.destroy(gl);
        }
    }
}

impl StillStore {
    /// The picture that stands in for the player's.
    pub fn shown(&self, state: &AppState) -> Option<&VideoFbo> {
        match state.still()? {
            Still::Full(frame) => self.full.kept.get(&frame),
            Still::Small(frame) => self.small.kept.get(&frame),
            Still::Caught => self.caught.as_ref(),
        }
    }

    /// When `tick` is due even if nothing else happens.
    pub fn deadline(&self) -> Option<Instant> {
        let run = self.source.as_ref().and_then(|s| s.deadline());
        let unused = [self.unused_since, self.last_drag].into_iter().flatten();
        run.into_iter().chain(unused.map(|at| at + KEEP)).min()
    }

    /// Get on with decoding, no longer than `until`. True when another picture has to be drawn
    /// on screen. `size` is the player's picture; `player` makes a second player.
    pub fn tick(
        &mut self,
        gl: &glow::Context,
        state: &mut AppState,
        size: (i32, i32),
        until: Instant,
        player: impl FnOnce() -> Result<FrameSource, String>,
    ) -> bool {
        if self.unavailable || size.0 <= 0 || size.1 <= 0 {
            return false;
        }
        let before = state.still();
        if self.size != size {
            self.size = size;
            state.drop_stills();
            self.drop_run(state);
            self.destroy_pictures(gl);
        }
        if self.epoch != state.stills_epoch() {
            self.epoch = state.stills_epoch();
            self.drop_run(state);
            self.full.retain(|_| false);
            self.small.retain(|_| false);
        }
        if state.still_run_obsolete() {
            self.drop_run(state);
        }
        self.pump(gl, state, until);
        if state.stills_wanted() {
            self.unused_since = None;
            if self.run.is_none()
                && let Err(e) = self.start(gl, state, player)
            {
                tracing::warn!("no pictures ahead: {e}");
                self.fail(state);
            }
        } else if self.source.as_ref().is_some_and(|s| s.is_open()) {
            let since = *self.unused_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= KEEP {
                self.unused_since = None;
                state.drop_stills();
                self.epoch = state.stills_epoch();
                self.close();
                self.destroy_pictures(gl);
            }
        }
        if state.dragging() {
            self.last_drag = Some(Instant::now());
        } else if self.last_drag.is_some_and(|at| at.elapsed() >= KEEP) {
            self.last_drag = None;
            state.drop_small();
            self.destroy_small(gl);
        }
        state.still() != before
    }

    fn start(
        &mut self,
        gl: &glow::Context,
        state: &mut AppState,
        player: impl FnOnce() -> Result<FrameSource, String>,
    ) -> Result<(), String> {
        let (w, h) = self.size;
        let pixels = w as usize * h as usize;
        let room = (BUDGET / (pixels * 4)).min(MOST);
        let Some(run) = state.next_still_run(room) else {
            return Ok(());
        };
        self.full.retain(|f| state.has_still(f));
        self.small.retain(|f| state.has_small_still(f));

        let source = match &mut self.source {
            Some(source) => source,
            None => match player() {
                Ok(source) => self.source.insert(source),
                Err(e) => {
                    self.unavailable = true;
                    state.no_stills();
                    return Err(e);
                }
            },
        };
        let path = state.snapshot.path.clone().ok_or("no file")?;
        let look = Look {
            hardware_decode: state.snapshot.hwdec_enabled,
            rotation: state.player.rotation,
            fit: state.snapshot.fit_mode,
        };
        let wanted = Some((path, look));
        if self.open != wanted || !source.is_open() {
            self.open = None;
            if let Some((path, look)) = &wanted {
                source.open(path, look)?;
            }
            self.open = wanted;
        }
        let decode = state.still_frames(&run).ok_or("frames without a time")?;
        let (pictures, size) = if run.small {
            let scale = (SMALL / pixels as f64).sqrt().min(1.0);
            let side = |s: i32| ((s as f64 * scale).round() as i32).max(1);
            (&mut self.small, (side(w), side(h)))
        } else {
            (&mut self.full, (w, h))
        };
        self.drawing
            .extend(run.pictures().map(|f| (f, pictures.take(gl, size))));
        source.run(decode.times, decode.gap, decode.inside)?;
        self.first = decode.first;
        self.run = Some(run);
        Ok(())
    }

    fn pump(&mut self, gl: &glow::Context, state: &mut AppState, until: Instant) {
        let Some(source) = &mut self.source else {
            return;
        };
        unsafe {
            use glow::HasContext;
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
        }
        let target = |picture: &VideoFbo| Target::Framebuffer {
            id: picture.raw_id(),
            width: picture.width,
            height: picture.height,
        };
        let catch = state
            .frame_to_catch()
            .filter(|_| self.run.as_ref().is_some_and(|run| run.small));
        if catch.is_some() {
            let big = self.caught.get_or_insert_with(|| VideoFbo::new(gl));
            big.ensure_size(gl, self.size.0, self.size.1);
        }
        let first = self.first;
        let mut passed = 0;
        let mut caught = None;
        let mut waiting = self.drawing.iter().peekable();
        let progress = source.pump(until, |n| {
            passed = n + 1;
            let frame = first + n;
            while waiting.next_if(|(f, _)| *f < frame).is_some() {}
            match (&self.caught, waiting.peek()) {
                (Some(big), _) if catch == Some(frame) => {
                    caught = catch;
                    target(big)
                }
                (_, Some((f, picture))) if *f == frame => target(picture),
                _ => Target::Nowhere,
            }
        });
        if passed > 0 && self.run.as_ref().is_some_and(|run| run.small) {
            let end = first + passed;
            let done = self.drawing.partition_point(|(f, _)| *f < end);
            let mut frames = Vec::with_capacity(done);
            for (frame, picture) in self.drawing.drain(..done) {
                if caught == Some(frame)
                    && let Some(big) = &self.caught
                {
                    big.shrink_to(gl, &picture);
                }
                frames.push(frame);
                self.small.keep(frame, picture);
            }
            state.still_run_at(end, &frames, caught);
        }
        match progress {
            Ok(Progress::Done) => {
                self.run = None;
                for (frame, picture) in self.drawing.drain(..) {
                    self.full.keep(frame, picture);
                }
                state.still_run_ended(true);
            }
            Ok(Progress::Idle | Progress::Working) => {}
            Err(e) => {
                tracing::warn!("decoding ahead failed: {e}");
                self.fail(state);
            }
        }
    }

    /// Start over with the next run.
    fn fail(&mut self, state: &mut AppState) {
        state.still_run_ended(false);
        self.close();
    }

    fn close(&mut self) {
        self.put_back();
        self.open = None;
        if let Some(source) = &mut self.source {
            source.close();
        }
    }

    /// Give up the run and take its buffers back.
    fn put_back(&mut self) -> bool {
        let run = self.run.take();
        let pictures = if run.as_ref().is_some_and(|run| run.small) {
            &mut self.small
        } else {
            &mut self.full
        };
        pictures
            .spare
            .extend(self.drawing.drain(..).map(|(_, picture)| picture));
        run.is_some()
    }

    fn drop_run(&mut self, state: &mut AppState) {
        if self.put_back()
            && let Some(source) = &mut self.source
        {
            source.cancel();
        }
        state.still_run_dropped();
    }

    fn destroy_small(&mut self, gl: &glow::Context) {
        self.small.destroy(gl);
        if let Some(caught) = self.caught.take() {
            caught.destroy(gl);
        }
    }

    fn destroy_pictures(&mut self, gl: &glow::Context) {
        self.full.destroy(gl);
        self.destroy_small(gl);
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        self.source = None;
        self.put_back();
        self.destroy_pictures(gl);
    }
}
