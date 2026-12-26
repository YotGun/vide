//! Pictures of the frames around the playhead, decoded ahead, so that a step shows its frame at
//! once and a drag the frames it passes, instead of after a seek. `crate::stills` decodes and
//! draws them. This decides which ones and when, and keeps the player itself on the way to the
//! frame on screen.
use super::*;
use playback_mpv::Seeks;
use std::{collections::BTreeSet, ops::RangeInclusive};

/// The player is left alone this long after a seek before anything is decoded ahead.
const REST: Duration = Duration::from_millis(60);
/// The pointer has to rest on the timeline this long before the frame there is decoded, so that
/// a click shows it at once.
const HOVERS: Duration = Duration::from_millis(40);
/// A step has to stand this long before the player follows, so that a held key only shows
/// pictures.
const FOLLOW_AFTER: Duration = Duration::from_millis(150);
/// How long a step waits for a picture on its way, or a picture for the player to catch up.
const PATIENCE: Duration = Duration::from_millis(900);
/// Runs that may fail before the file is left to the player.
const FAILURES: u8 = 3;
/// Small pictures for drags: how many are kept, and how many a second of footage gets.
const SMALL_MOST: usize = 128;
const SMALL_RATE: f64 = 15.0;
/// A drag has to stay in a group of frames this long before the group is decoded.
const ENTERED: Duration = Duration::from_millis(30);
/// A run that begins this many frames after a keyframe, or fewer, is decoded from there.
const LEAD: usize = 60;
/// Up to this many seconds of footage per second, a drag gets every frame at full size.
const SLOW: f64 = 1.5;

#[derive(Default)]
pub struct Stills {
    /// Changes when the pictures no longer look like the player's.
    epoch: u64,
    /// Frames with a picture, confirmed to show just that frame.
    ready: BTreeSet<usize>,
    /// Frames with a small picture. Good enough while the pointer moves.
    small: BTreeSet<usize>,
    /// The frame under the pointer, drawn at full size when a small run came by.
    caught: Option<usize>,
    /// Frames being decoded, and the first one that is not yet.
    run: Option<Run>,
    passed: usize,
    /// The frame steps led to, until the player shows it itself.
    goal: Option<Goal>,
    /// The picture drawn in place of the player's.
    shown: Option<Still>,
    /// Set when the player was sent elsewhere: its next new picture replaces `shown`.
    leaving: Option<Mark>,
    /// The player's last seek, until its picture is there.
    sent: Option<Sent>,
    drag: Option<Drag>,
    /// The frame a click on the timeline would lead to, since when the pointer has been there,
    /// and whether the UI has said so again.
    hover: Option<(usize, Instant)>,
    hover_seen: bool,
    /// Frames were stepped through since playback stopped.
    stepped: bool,
    /// When the player was last told to go one frame on. It says it plays until it is there.
    step_sent: Option<Instant>,
    last_seek: Option<Instant>,
    /// When `next_still_run` may have an answer that it does not have yet.
    due: Option<Instant>,
    /// Seeking to a keyframe leads elsewhere in this file.
    misses: bool,
    failures: u8,
}

/// A picture decoded ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Still {
    Full(usize),
    Small(usize),
    Caught,
}

/// Consecutive frames to decode. Every `every`th gets a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub frames: RangeInclusive<usize>,
    pub every: usize,
    pub small: bool,
    /// Just the frame a click would lead to.
    hover: bool,
}

impl Run {
    fn full(frames: RangeInclusive<usize>) -> Self {
        Self {
            frames,
            every: 1,
            small: false,
            hover: false,
        }
    }

    pub fn pictures(&self) -> impl Iterator<Item = usize> + use<> {
        self.frames.clone().step_by(self.every)
    }
}

/// The consecutive frames that have to be decoded for a run, see `FrameSource::run`.
pub struct Decode {
    pub first: usize,
    pub times: Vec<f64>,
    pub gap: f64,
    pub inside: Option<f64>,
}

#[derive(Clone, Copy)]
struct Sent {
    /// The frame it leads to, and whether no other will do.
    frame: Option<usize>,
    wanted: bool,
    /// Whether the player decodes up to that frame, instead of starting with it.
    exact: bool,
    mark: Mark,
}

/// What the player had done at some moment: pictures of another frame shown, and seeks begun.
#[derive(Clone, Copy)]
struct Mark {
    pictures: u64,
    seeks: u64,
    at: Instant,
}

struct Drag {
    /// The frame on the player's own picture, and how many seeks had ended by then.
    own: Option<usize>,
    seeks: u64,
    /// First frame of the group the pointer is in, and since when.
    group: Option<usize>,
    entered: Instant,
    slow: bool,
}

#[derive(Clone, Copy)]
struct Goal {
    frame: usize,
    /// When the step was made, or the player sent after it.
    since: Instant,
    player: Follow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Follow {
    At(Instant),
    /// On its way since the player had shown this many new pictures.
    Coming(u64),
}

impl AppState {
    fn new_pictures(&self) -> u64 {
        self.backend.as_ref().map_or(0, |b| b.new_pictures())
    }

    fn seeks(&self) -> Seeks {
        let none = Seeks {
            sent: 0,
            done: 0,
            led_to: self.snapshot.position_secs,
        };
        self.backend.as_ref().map_or(none, |b| b.seeks())
    }

    fn player_seeks(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.is_seek_in_flight())
    }

    fn mark(&self) -> Mark {
        Mark {
            pictures: self.new_pictures(),
            seeks: self.seeks().sent,
            at: Instant::now(),
        }
    }

    /// The picture to draw instead of the player's.
    pub fn still(&self) -> Option<Still> {
        self.stills.shown
    }

    fn frame_near(&self, secs: f64) -> Option<usize> {
        frame_at(self.current_index.as_ref()?, secs, self.playback_origin_us)
    }

    pub fn stills_epoch(&self) -> u64 {
        self.stills.epoch
    }

    /// The frame steps led to while the player is still elsewhere.
    pub(super) fn stepped_to(&self) -> Option<usize> {
        self.stills.goal.as_ref().map(|g| g.frame)
    }

    /// None of the pictures match the player's any more: another file, size or look.
    pub fn drop_stills(&mut self) {
        self.stills = Stills {
            epoch: self.stills.epoch + 1,
            goal: self.stills.goal,
            stepped: self.stills.stepped,
            step_sent: self.stills.step_sent,
            sent: self.stills.sent,
            misses: self.stills.misses,
            drag: self.stills.drag.take(),
            hover: self.stills.hover,
            hover_seen: self.stills.hover_seen,
            ..Default::default()
        };
    }

    pub(super) fn reset_stills(&mut self) {
        self.drop_stills();
        self.stills = Stills {
            epoch: self.stills.epoch,
            ..Default::default()
        };
    }

    /// The player is about to go somewhere else. Its last picture may be older than the one on
    /// screen, so that stays until there is a new one.
    pub(super) fn leave_still(&mut self) {
        self.stills.goal = None;
        self.stills.sent = None;
        self.stills.last_seek = Some(Instant::now());
        if self.stills.shown.is_some() && self.stills.leaving.is_none() {
            self.stills.leaving = Some(self.mark());
        }
    }

    /// The seek that takes the player to the frame at `secs`, or to the keyframe before it.
    pub(super) fn player_seek(&mut self, secs: f64, mode: SeekMode) -> PlaybackCommand {
        let wanted = mode == SeekMode::Accurate;
        let frame = self.frame_near(secs);
        let group = self.group_of(frame);
        // An exact seek to a keyframe often decodes the whole group before it for nothing.
        let at_key = frame == group && self.is_mp4() && !self.stills.misses;
        let inside = self
            .current_index
            .as_ref()
            .filter(|_| !wanted || at_key)
            .and_then(|idx| late_in_group(idx, group?, self.playback_origin_us));
        self.stills.sent = Some(Sent {
            frame: if wanted { frame } else { group },
            wanted,
            exact: wanted && inside.is_none(),
            mark: self.mark(),
        });
        match inside {
            Some(target_secs) => PlaybackCommand::Seek {
                target_secs,
                mode: SeekMode::Keyframe,
            },
            None => PlaybackCommand::Seek {
                target_secs: secs,
                mode,
            },
        }
    }

    fn is_mp4(&self) -> bool {
        let extension = self.snapshot.path.as_ref().and_then(|p| p.extension());
        extension.is_some_and(|e| {
            ["mp4", "m4v", "mov"]
                .iter()
                .any(|m| e.eq_ignore_ascii_case(m))
        })
    }

    /// First frame of the group that has to be decoded for `frame`.
    fn group_of(&self, frame: Option<usize>) -> Option<usize> {
        let idx = self.current_index.as_ref()?;
        // Before the first keyframe, frames belong to one that is hidden.
        Some(idx.last_keyframe_at_or_before(frame?).unwrap_or(0))
    }

    pub fn dragging(&self) -> bool {
        self.stills.drag.is_some() && (self.scrubbing_seek || self.dragging_trim_handle)
    }

    pub(super) fn begin_drag(&mut self) {
        let own = self.frame_near(self.snapshot.position_secs);
        // A seek still under way is for a place the pointer has left.
        let settled = !self.player_seeks() && self.stills.goal.is_none();
        self.stills.goal = None;
        self.stills.drag = Some(Drag {
            own,
            seeks: self.seeks().done,
            group: self.group_of(own).filter(|_| settled),
            entered: Instant::now(),
            slow: true,
        });
    }

    /// What the player has to do when the pointer of a drag moves to `secs`, at `speed` seconds
    /// of footage per second. A keyframe takes no time, so that is the first picture of every
    /// group of frames. Within the group the pictures decoded ahead follow the pointer, or
    /// exact seeks where there are none.
    pub(super) fn drag_to(&mut self, secs: f64, speed: f64) -> Option<SeekMode> {
        let frame = self.frame_near(secs);
        let group = self.group_of(frame);
        let pictures = self.stills_wanted() && self.small_ones();
        // Near enough to let it finish.
        let near = |sent: &Sent| {
            let away = sent.frame.zip(frame).map(|(a, b)| a.abs_diff(b));
            away.is_some_and(|n| n <= self.small_every())
        };
        let refining = self.stills.sent.is_some_and(|s| s.exact && !near(&s));
        let Some(drag) = &mut self.stills.drag else {
            return Some(SeekMode::Keyframe);
        };
        drag.slow = speed <= SLOW;
        if group.is_none() || drag.group != group {
            drag.group = group;
            drag.entered = Instant::now();
            return Some(SeekMode::Keyframe);
        }
        if pictures {
            refining.then_some(SeekMode::Keyframe)
        } else {
            Some(SeekMode::Accurate)
        }
    }

    /// Whether the player shows the frame at `secs`, or is on its way there. From now on no
    /// other will do.
    pub(super) fn player_will_show(&mut self, secs: f64) -> bool {
        let frame = self.frame_near(secs);
        let to = match (&mut self.stills.sent, &self.stills.drag) {
            (Some(sent), _) => {
                sent.wanted |= sent.frame == frame;
                sent.frame
            }
            (None, Some(drag)) => drag.own,
            (None, None) => None,
        };
        frame.is_some() && to == frame
    }

    /// Whether the run has just caught the frame under the pointer, or is about to, which is
    /// sooner than the player could be there.
    pub(super) fn catches_pointer(&self) -> bool {
        let pointer = self.frame_near(self.scrub_preview_secs);
        self.stills.run.as_ref().is_some_and(|run| {
            let left = self.stills.passed..=*run.frames.end();
            let comes = |f: usize| left.contains(&f) || self.stills.caught == Some(f);
            run.small && pointer.is_some_and(comes)
        })
    }

    /// The pointer let go, and the player was sent to the frame there if it has to move.
    pub(super) fn end_drag(&mut self) {
        self.stills.drag = None;
        if self.stills.leaving.is_none() && self.stills.shown.is_some() {
            self.stills.leaving = self.stills.sent.map(|s| s.mark);
            if self.stills.leaving.is_none() {
                self.stills.shown = None;
            }
        }
    }

    /// Whichever picture is nearest to `at`, the sharpest of them. None is the player's own.
    fn nearest_still(&self, at: usize) -> Option<Still> {
        let drag = self.stills.drag.as_ref()?;
        let near = |frames: &BTreeSet<usize>| {
            let before = frames.range(..=at).next_back();
            let after = frames.range(at..).next();
            let both = before.into_iter().chain(after).copied();
            both.min_by_key(|f| f.abs_diff(at))
        };
        let own = drag.own.map(|f| (f, None));
        let full = near(&self.stills.ready).map(|f| (f, Some(Still::Full(f))));
        let caught = self.stills.caught.map(|f| (f, Some(Still::Caught)));
        let small = near(&self.stills.small).map(|f| (f, Some(Still::Small(f))));
        [own, full, caught, small]
            .into_iter()
            .flatten()
            .min_by_key(|(f, _)| f.abs_diff(at))?
            .1
    }

    /// The player is about to go one frame on.
    pub(super) fn note_step(&mut self) {
        self.stills.step_sent = Some(Instant::now());
    }

    /// Whether the player runs, and not only to the next frame.
    pub(super) fn plays(&self) -> bool {
        let steps = self
            .stills
            .step_sent
            .is_some_and(|at| at.elapsed() < PATIENCE);
        self.snapshot.state == PlaybackState::Playing && !steps
    }

    /// Playback goes on from the frame on screen.
    pub(super) fn play_from_still(&mut self) {
        let goal = self.stills.goal.take();
        self.leave_still();
        if let Some(goal) = goal.filter(|g| matches!(g.player, Follow::At(_))) {
            self.send_player_to(goal.frame);
        }
        self.stills.stepped = false;
        self.stills.step_sent = None;
    }

    fn send_player_to(&mut self, frame: usize) {
        if let Some(idx) = &self.current_index
            && let Some(secs) = frame_seek_secs(idx, frame, self.playback_origin_us)
        {
            let seek = self.player_seek(secs, SeekMode::Accurate);
            if let Some(b) = &self.backend {
                let _ = b.send(seek);
                b.flush_pending_seek();
            }
        }
    }

    /// The pointer is on the timeline, where a click leads to `secs`.
    pub fn hover_timeline(&mut self, secs: f64) {
        self.stills.hover_seen = true;
        let frame = self.frame_near(secs);
        if self.stills.hover.map(|(f, _)| f) != frame {
            self.stills.hover = frame.map(|f| (f, Instant::now()));
        }
    }

    /// The UI is drawn, and has called `hover_timeline` if the pointer is there.
    pub fn end_hover(&mut self) {
        if !std::mem::take(&mut self.stills.hover_seen) {
            self.stills.hover = None;
        }
    }

    /// Whether a picture of `frame` is being decoded.
    fn comes(&self, frame: usize) -> bool {
        let run = self.stills.run.as_ref();
        run.is_some_and(|run| !run.small && run.frames.contains(&frame))
    }

    /// Show `frame` once the run that is decoding it is there, and send the player after it. At
    /// the same time both would take longer. False if there is no such run.
    pub(super) fn await_still(&mut self, frame: usize) -> bool {
        if self.plays() || !self.comes(frame) {
            return false;
        }
        let now = Instant::now();
        self.stills.leaving = None;
        self.stills.goal = Some(Goal {
            frame,
            since: now,
            player: Follow::At(now),
        });
        true
    }

    /// Step to `frame` with a picture that is ready or on its way. False if there is none.
    /// `next` when the player is at rest on the frame before.
    pub(super) fn step_to_still(&mut self, frame: usize, next: bool) -> bool {
        self.stills.stepped = true;
        let ready = self.stills.ready.contains(&frame);
        if !ready && !self.comes(frame) {
            return false;
        }
        let now = Instant::now();
        let player = if next {
            // The player only has to decode one more frame.
            let before = self.new_pictures();
            self.note_step();
            if let Some(b) = &self.backend {
                let _ = b.send(PlaybackCommand::StepFrame(StepDirection::Forward));
            }
            Follow::Coming(before)
        } else {
            Follow::At(now + FOLLOW_AFTER)
        };
        self.stills.leaving = None;
        self.stills.goal = Some(Goal {
            frame,
            since: now,
            player,
        });
        if ready {
            self.stills.shown = Some(Still::Full(frame));
        }
        self.seek_display_lock = None;
        self.playhead_anchor = None;
        self.current_frame_idx = frame;
        true
    }

    /// Called every frame, after the player's position was read and again once its picture was
    /// drawn.
    pub fn poll_stills(&mut self) {
        let now = Instant::now();
        let seeking = self.snapshot.state == PlaybackState::Seeking;
        let late = |since| now - since > PATIENCE && !seeking;
        let pictures = self.new_pictures();
        let seeks = self.seeks();
        let at_rest = !self.player_seeks();
        if let Some(from) = self.stills.leaving
            && (pictures > from.pictures && (at_rest || seeks.done > from.seeks) || late(from.at))
        {
            self.stills.leaving = None;
            self.stills.shown = None;
        }
        let own = self.frame_near(seeks.led_to);
        if let Some(drag) = &mut self.stills.drag
            && drag.seeks != seeks.done
        {
            drag.seeks = seeks.done;
            drag.own = own;
        }
        if let Some(sent) = self.stills.sent {
            let there = pictures > sent.mark.pictures && at_rest || late(sent.mark.at);
            let wanted = sent.frame.filter(|_| sent.wanted);
            if there {
                self.stills.sent = None;
            }
            if let Some(frame) = wanted
                && there
                && !sent.exact
                && own != wanted
            {
                self.stills.misses = true;
                self.send_player_to(frame);
            } else if let Some(frame) = wanted.filter(|f| self.stills.ready.contains(f))
                && !there
                && self.stills.goal.is_none()
            {
                // Decoded ahead, because the pointer rested there or it was near.
                self.stills.shown = Some(Still::Full(frame));
                self.stills.leaving = Some(sent.mark);
            }
        }
        if self.dragging() {
            let pointer = self.frame_near(self.scrub_preview_secs);
            self.stills.leaving = None;
            self.stills.shown = pointer.and_then(|at| self.nearest_still(at));
            return;
        }
        let Some(Goal {
            frame,
            since,
            player,
        }) = self.stills.goal
        else {
            return;
        };
        if self.stills.shown != Some(Still::Full(frame)) {
            if self.stills.ready.contains(&frame) {
                self.stills.shown = Some(Still::Full(frame));
            } else if self.stills.run.is_none() || now - since > PATIENCE {
                // No picture after all: the player shows the frame.
                self.seek_to_frame(frame, SeekMode::Accurate);
                return;
            }
        }
        match player {
            Follow::At(at) if now >= at && self.stills.shown == Some(Still::Full(frame)) => {
                let before = self.new_pictures();
                self.send_player_to(frame);
                self.stills.goal = Some(Goal {
                    frame,
                    since: now,
                    player: Follow::Coming(before),
                });
            }
            Follow::Coming(before) => {
                let drawn = pictures > before && at_rest;
                // Not the live position: the next step counts from this one.
                let there = self.frame_near(self.snapshot.position_secs) == Some(frame);
                if drawn && there {
                    self.stills.goal = None;
                    self.stills.shown = None;
                } else if late(since) {
                    // It ended up elsewhere, for example because it had already moved on.
                    self.seek_to_frame(frame, SeekMode::Accurate);
                }
            }
            Follow::At(_) => {}
        }
    }

    /// Whether the player rests and is likely to be stepped.
    fn stands(&self) -> bool {
        (self.trim_mode || self.stills.stepped)
            && !self.plays()
            && matches!(
                self.snapshot.state,
                PlaybackState::ReadyPaused
                    | PlaybackState::Playing
                    | PlaybackState::Seeking
                    | PlaybackState::Ended
            )
    }

    /// Whether pictures decoded ahead are of use now, and match the player's.
    pub fn stills_wanted(&self) -> bool {
        self.is_video_view_active()
            && !self.is_audio_only()
            && !self.switching_video
            && (self.dragging() || self.stands() || self.stills.hover.is_some())
            && self.stills.failures < FAILURES
            && self
                .current_index
                .as_ref()
                .is_some_and(|idx| idx.reliable && idx.len() > 1)
            && !self
                .snapshot
                .tracks
                .iter()
                .any(|t| t.kind == media_core::TrackKind::Subtitle && t.selected)
    }

    /// A small picture shows the same as a big one, unless the video keeps its own size.
    fn small_ones(&self) -> bool {
        self.snapshot.fit_mode != VideoFitMode::Original
    }

    /// Whether the player is busy, so that decoding ahead would only slow it down.
    pub(super) fn player_moves(&self) -> bool {
        self.seek_display_lock.is_some()
            || self.stills.leaving.is_some()
            || self.stills.last_seek.is_some_and(|at| at.elapsed() < REST)
    }

    /// The frames to decode next, with room for `room` full pictures. Also makes that room:
    /// every picture it does not count on is forgotten.
    pub fn next_still_run(&mut self, room: usize) -> Option<Run> {
        if self.stills.run.is_some() || !self.stills_wanted() {
            return None;
        }
        let frames = self.current_index.as_ref()?.len();
        let stepped = self.stepped_to();
        let at = if self.dragging() {
            self.frame_near(self.scrub_preview_secs)?
        } else {
            stepped.or_else(|| self.frame_near(self.snapshot.position_secs))?
        };
        let click = self
            .stills
            .hover
            .filter(|(f, _)| *f != at && !self.stills.ready.contains(f));
        self.stills.due = None;
        let run = if self.dragging() {
            self.drag_run(at, room)?
        } else if self.player_moves() {
            self.stills.due = self.stills.last_seek.map(|at| at + REST);
            return None;
        } else if let Some((frame, since)) = click
            && since.elapsed() >= HOVERS
        {
            Run {
                hover: true,
                ..Run::full(frame..=frame)
            }
        } else {
            self.stills.due = click.map(|(_, since)| since + HOVERS);
            if !self.stands() {
                return None;
            }
            let ready = &self.stills.ready;
            Run::full(missing_run(ready, at, frames, room, stepped.is_none())?)
        };
        let (pictures, near, room) = if run.small {
            (&mut self.stills.small, at..=at, SMALL_MOST)
        } else {
            (&mut self.stills.ready, window(at, frames, room), room)
        };
        let kept = room.saturating_sub(run.pictures().count());
        while pictures.len() > kept {
            let (first, last) = (*pictures.first()?, *pictures.last()?);
            let before = near.start().saturating_sub(first);
            let after = last.saturating_sub(*near.end());
            pictures.remove(if before >= after { &first } else { &last });
        }
        self.stills.passed = *run.frames.start();
        self.stills.run = Some(run.clone());
        Some(run)
    }

    /// What a drag needs next, with the pointer on `at`. While it moves, that is the group of
    /// frames it is in. Where it rests or crawls, every frame around it at full size.
    fn drag_run(&self, at: usize, room: usize) -> Option<Run> {
        let drag = self.stills.drag.as_ref()?;
        // The player goes first: with the keyframe of a new group, and the frame at rest.
        if self.stills.sent.is_some() || drag.entered.elapsed() < ENTERED {
            return None;
        }
        let idx = self.current_index.as_ref()?;
        let rests = self.scrub_refine_at.is_none();
        let full = || missing_run(&self.stills.ready, at, idx.len(), room, rests).map(Run::full);
        let small = |most| {
            let every = self.small_every();
            self.small_ones()
                .then(|| small_run(&self.stills.small, at, idx, every, most))
                .flatten()
        };
        if rests {
            full().or_else(|| small(SMALL_MOST))
        } else {
            small(1)
                .or_else(|| drag.slow.then(full).flatten())
                .or_else(|| small(SMALL_MOST))
        }
    }

    /// Which frames get a small picture.
    fn small_every(&self) -> usize {
        let rate = self.current_index.as_ref().and_then(|idx| {
            let last = pb_secs(idx, idx.len().checked_sub(1)?, self.playback_origin_us)?;
            let first = pb_secs(idx, 0, self.playback_origin_us)?;
            (last > first).then(|| (idx.len() - 1) as f64 / (last - first))
        });
        (rate.unwrap_or(30.0) / SMALL_RATE).round().max(1.0) as usize
    }

    /// What to decode for a run.
    pub fn still_frames(&self, run: &Run) -> Option<Decode> {
        let idx = self.current_index.as_ref()?;
        let secs = |f| pb_secs(idx, f, self.playback_origin_us);
        let (wanted, end) = (*run.frames.start(), *run.frames.end());
        // From the keyframe if that is near. The frames in between are decoded either way.
        let inside = idx
            .last_keyframe_at_or_before(wanted)
            .filter(|key| wanted - key <= LEAD)
            .and_then(|key| Some((key, late_in_group(idx, key, self.playback_origin_us)?)));
        let first = inside.map_or(wanted, |(key, _)| key);
        let around: Option<Vec<_>> = (first.saturating_sub(1)..=(end + 1).min(idx.len() - 1))
            .map(secs)
            .collect();
        let gap = around?
            .windows(2)
            .map(|w| w[1] - w[0])
            .fold(f64::INFINITY, f64::min);
        Some(Decode {
            first,
            times: (first..=end).map(secs).collect::<Option<_>>()?,
            gap: Some(gap).filter(|gap| *gap > 0.0 && gap.is_finite())?,
            inside: inside.map(|(_, at)| at),
        })
    }

    /// The frame a small run should draw at full size when it comes by.
    pub fn frame_to_catch(&self) -> Option<usize> {
        let pointer = || self.frame_near(self.scrub_preview_secs);
        self.dragging().then(pointer).flatten()
    }

    /// The run has come to `frame`, with small pictures of these, and one at full size of the
    /// frame to catch.
    pub fn still_run_at(&mut self, frame: usize, small: &[usize], caught: Option<usize>) {
        self.stills.passed = self.stills.passed.max(frame);
        self.stills.small.extend(small);
        if caught.is_some() {
            self.stills.caught = caught;
        }
        if self.dragging() {
            self.poll_stills();
        }
    }

    /// The run ended: with a picture of every frame, or with none that can be trusted.
    pub fn still_run_ended(&mut self, complete: bool) {
        let Some(run) = self.stills.run.take() else {
            return;
        };
        if !complete {
            self.stills.failures += 1;
            self.drop_small();
        } else if !run.small {
            self.stills.ready.extend(run.frames);
            self.poll_stills();
        }
    }

    /// No pictures can be had at all.
    pub fn no_stills(&mut self) {
        self.stills.failures = FAILURES;
    }

    /// The small pictures are gone.
    pub fn drop_small(&mut self) {
        self.stills.small.clear();
        self.stills.caught = None;
        if matches!(self.stills.shown, Some(Still::Small(_) | Still::Caught)) {
            self.stills.shown = None;
        }
    }

    /// Whether the run is no longer worth its decoder time.
    pub fn still_run_obsolete(&self) -> bool {
        let Some(run) = &self.stills.run else {
            return false;
        };
        if !self.stills_wanted() {
            return true;
        }
        if self.stepped_to().is_some_and(|f| self.comes(f)) {
            return false;
        }
        if !self.dragging() {
            let left = if run.hover {
                self.stills
                    .hover
                    .is_none_or(|(f, _)| !run.frames.contains(&f))
            } else {
                run.small || !self.stands()
            };
            return left || self.player_moves();
        }
        // The player's exact frame comes first, and the frames around the pointer.
        let (Some(at), Some(idx)) = (
            self.frame_near(self.scrub_preview_secs),
            self.current_index.as_ref(),
        ) else {
            return true;
        };
        self.stills.sent.is_some_and(|s| s.exact)
            || if run.small {
                small_run(&self.stills.small, at, idx, run.every, 1)
                    .is_some_and(|own| !own.frames.contains(run.frames.end()))
            } else {
                // The pointer may have gone a little further meanwhile.
                let near = run.frames.clone().count();
                at + near < *run.frames.start() || at > *run.frames.end() + near
            }
    }

    pub fn still_run_dropped(&mut self) {
        self.stills.run = None;
    }

    pub fn has_still(&self, frame: usize) -> bool {
        self.stills.ready.contains(&frame)
    }

    pub fn has_small_still(&self, frame: usize) -> bool {
        self.stills.small.contains(&frame)
    }

    /// Whether `poll` has to run at the display's pace.
    pub(super) fn stills_moving(&self) -> bool {
        self.stills.goal.is_some() || self.stills.leaving.is_some() || self.stills.sent.is_some()
    }

    /// When to ask for the next run again, if nothing happens before.
    pub(super) fn stills_due(&self) -> Option<Instant> {
        self.stills.due.filter(|_| self.stills_wanted())
    }
}

/// Where to seek to land exactly on `frame`.
pub fn frame_seek_secs(idx: &FrameIndex, frame: usize, origin_us: i64) -> Option<f64> {
    let at = pb_secs(idx, frame, origin_us)?;
    let gap = match frame.checked_sub(1) {
        Some(before) => at - pb_secs(idx, before, origin_us)?,
        None => f64::INFINITY,
    };
    Some(playback_mpv::exact_target(at, gap))
}

/// Where to seek to land on the keyframe `key`. mpv seeks earlier than told by the length of the
/// audio's lead-in, mostly 20 ms but up to seconds in a cut file, and then finds the keyframe
/// before. So late in the group, but not where its last frames may already count as the next.
fn late_in_group(idx: &FrameIndex, key: usize, origin_us: i64) -> Option<f64> {
    if !idx.reliable || !idx.get(key)?.keyframe {
        return None;
    }
    let next = idx.first_keyframe_at_or_after(key + 1);
    let from = pb_secs(idx, key, origin_us)?;
    let to = pb_secs(idx, next.unwrap_or(idx.len() - 1), origin_us)?;
    (to - from > 0.3).then(|| to - ((to - from) / 8.0).max(0.1))
}

/// The frames around `at` that get one of `room` pictures. Two thirds lie behind it, where the
/// player itself is slow.
fn window(at: usize, frames: usize, room: usize) -> RangeInclusive<usize> {
    let behind = (room * 2 / 3).min(at);
    at - behind..=(at + (room - behind).max(1) - 1).min(frames.max(1) - 1)
}

/// The nearest frames around `at` without a picture. A run costs a seek, so it waits until
/// enough of its side is missing: a quarter while the playhead `rests`, half while a key is held.
fn missing_run(
    ready: &BTreeSet<usize>,
    at: usize,
    frames: usize,
    room: usize,
    rests: bool,
) -> Option<RangeInclusive<usize>> {
    if room < 3 || at >= frames {
        return None;
    }
    let (first, last) = window(at, frames, room).into_inner();
    let missing = |f: &usize| !ready.contains(f);
    let low = |left: usize, side: usize| left * 4 <= side * if rests { 3 } else { 2 };
    if let Some(end) = (first..=at).rev().find(missing)
        && low(at - end, at - first)
    {
        let start = (first..=end).rev().take_while(missing).last()?;
        return Some(start..=end);
    }
    let start = (at + 1..=last).find(missing)?;
    if !low(start - at - 1, last - at) {
        return None;
    }
    let end = (start..=last).take_while(missing).last()?;
    Some(start..=end)
}

/// The frames to decode for small pictures around `at`, one of `every` frames each: the group
/// it is in, then its neighbours, the nearest first, as long as there are no more than `most`
/// pictures. Groups are decoded whole, because every run starts at a keyframe anyway; long ones
/// in parts. The first part always counts.
fn small_run(
    small: &BTreeSet<usize>,
    at: usize,
    idx: &FrameIndex,
    every: usize,
    most: usize,
) -> Option<Run> {
    let reach = SMALL_MOST / 2 * every;
    let part = |frame: usize| {
        let key = idx.last_keyframe_at_or_before(frame).unwrap_or(0);
        let first = key + (frame - key) / reach * reach;
        let ahead = (first + 1..idx.len()).take(reach - 1);
        let last = ahead.take_while(|f| !idx.entries[*f].keyframe).last();
        (first, last.unwrap_or(first))
    };
    let mut next = part(at.min(idx.len().checked_sub(1)?));
    let (mut first, mut last) = next;
    let mut count = 0;
    loop {
        let pictures = (next.0..next.1 + 1).step_by(every);
        if count > 0 && count + pictures.len() > most {
            return None;
        }
        count += pictures.len();
        let mut missing = pictures.filter(|f| !small.contains(f));
        if let Some(from) = missing.next() {
            return Some(Run {
                frames: from..=missing.next_back().unwrap_or(from),
                every,
                small: true,
                hover: false,
            });
        }
        let before = first.checked_sub(1);
        let after = Some(last + 1).filter(|f| *f < idx.len());
        next = part(match (before, after) {
            (Some(b), Some(a)) if at - b > a - at => a,
            (Some(b), _) => b,
            (None, Some(a)) => a,
            (None, None) => return None,
        });
        first = first.min(next.0);
        last = last.max(next.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_core::{FrameEntry, Rational};

    /// 1000 frames at 60 per second, with a keyframe every 250.
    fn index() -> FrameIndex {
        FrameIndex {
            time_base: Rational::new(1, 60).unwrap(),
            start_time: Some(0),
            entries: (0..1000)
                .map(|i| FrameEntry {
                    pts: i,
                    duration: Some(1),
                    keyframe: i % 250 == 0,
                    size: 1000,
                })
                .collect(),
            has_reordering: false,
            reliable: true,
            version: media_core::FRAME_INDEX_VERSION,
        }
    }

    fn secs(frame: usize) -> f64 {
        pb_secs(&index(), frame, 0).unwrap()
    }

    /// A paused clip in trim mode, on frame 100. There is no player, so none of its pictures
    /// ever arrive.
    fn state() -> AppState {
        let mut s = AppState::for_ui_test();
        s.snapshot.path = Some("clip.mp4".into());
        s.snapshot.state = PlaybackState::ReadyPaused;
        s.snapshot.duration_secs = 1000.0 / 60.0;
        s.snapshot.position_secs = secs(100);
        s.snapshot.video_width = 1920;
        s.snapshot.video_height = 1080;
        s.loading_from_landing = false;
        s.current_index = Some(Arc::new(index()));
        s.trim_mode = true;
        assert!(s.stills_wanted());
        s
    }

    fn ready(s: &mut AppState, frames: RangeInclusive<usize>) {
        s.stills.ready.extend(frames);
    }

    /// Decode what is asked for until nothing is.
    fn decode(s: &mut AppState, room: usize) -> Vec<RangeInclusive<usize>> {
        let mut runs = Vec::new();
        while let Some(run) = s.next_still_run(room) {
            runs.push(run.frames.clone());
            if run.small {
                let pictures: Vec<_> = run.pictures().collect();
                s.still_run_at(run.frames.end() + 1, &pictures, None);
            }
            s.still_run_ended(true);
            assert!(s.stills.ready.len() <= room && s.stills.small.len() <= SMALL_MOST);
            assert!(runs.len() < 20, "{runs:?}");
        }
        runs
    }

    #[test]
    fn pictures_surround_the_playhead() {
        let mut s = state();
        assert_eq!(decode(&mut s, 30), [80..=100, 101..=109]);
        // A held key needs the next ones only once half of its side is gone.
        assert_eq!(missing_run(&s.stills.ready, 95, 1000, 30, false), None);
        let more = missing_run(&s.stills.ready, 89, 1000, 30, false);
        assert_eq!(more, Some(69..=79));
        // Resting, a quarter.
        let more = missing_run(&s.stills.ready, 94, 1000, 30, true);
        assert_eq!(more, Some(74..=79));

        // The farthest ones make room.
        s.snapshot.position_secs = secs(120);
        assert_eq!(decode(&mut s, 30), [110..=120, 121..=129]);
        assert_eq!(s.stills.ready, (100..=129).collect());

        let none = BTreeSet::new();
        assert_eq!(missing_run(&none, 0, 1000, 30, true), Some(0..=0));
        assert_eq!(missing_run(&none, 999, 1000, 30, true), Some(979..=999));
        assert_eq!(missing_run(&none, 1, 2, 30, true), Some(0..=1));
        assert_eq!(missing_run(&none, 0, 0, 30, true), None);
        assert_eq!(missing_run(&none, 5, 1000, 2, true), None, "no room");
        assert_eq!(window(0, 1000, 30), 0..=29);
        assert_eq!(window(999, 1000, 30), 979..=999);
    }

    #[test]
    fn small_pictures_come_by_groups_nearest_first() {
        let idx = index();
        let mut small = BTreeSet::new();
        let run = |small: &BTreeSet<usize>, at, most| {
            small_run(small, at, &idx, 4, most).map(|r| r.frames)
        };
        assert_eq!(run(&small, 480, 1), Some(250..=498));
        small.extend((250..=498).step_by(4));
        assert_eq!(run(&small, 480, 1), None, "only its own group");
        assert_eq!(run(&small, 480, SMALL_MOST), Some(500..=748));
        assert_eq!(run(&small, 260, SMALL_MOST), Some(0..=248));
        small.extend((0..=248).step_by(4));
        assert_eq!(run(&small, 260, SMALL_MOST), None, "enough");
        // What is there already is not decoded again.
        let some = (250..=298).step_by(4).collect();
        assert_eq!(run(&some, 480, 1), Some(302..=498));

        // Without keyframes, only a part at a time.
        let mut long = index();
        for e in &mut long.entries {
            e.keyframe = false;
        }
        let none = BTreeSet::new();
        let frames = |at| small_run(&none, at, &long, 4, 1).unwrap().frames;
        assert_eq!((frames(10), frames(600)), (0..=252, 512..=764));
    }

    #[test]
    fn steps_show_their_pictures_and_add_up() {
        let mut s = state();
        ready(&mut s, 90..=105);
        for frame in [99, 98, 97] {
            s.step_frame(StepDirection::Backward);
            assert_eq!(s.still(), Some(Still::Full(frame)));
            assert_eq!(s.display_position_secs(), secs(frame));
            assert!(
                s.stills.sent.is_none(),
                "the player waits for the last step"
            );
        }
        s.step_frame(StepDirection::Forward);
        assert_eq!(s.still(), Some(Still::Full(98)));

        // The player follows, and the picture stays until it is there.
        let goal = s.stills.goal.as_mut().unwrap();
        goal.player = Follow::At(Instant::now());
        s.poll_stills();
        assert_eq!(s.stills.sent.unwrap().frame, Some(98));
        assert_eq!(s.still(), Some(Still::Full(98)));

        // Playing goes on from there.
        s.step_frame(StepDirection::Backward);
        s.send_cmd(PlaybackCommand::Play);
        assert_eq!(s.stills.sent.unwrap().frame, Some(97));
        assert_eq!((s.stepped_to(), s.still()), (None, Some(Still::Full(97))));

        // Without a picture the player has to show the frame.
        let mut s = state();
        s.step_frame(StepDirection::Backward);
        assert_eq!((s.still(), s.stepped_to()), (None, None));
        assert_eq!(s.stills.sent.unwrap().frame, Some(99));
        assert_eq!(s.display_position_secs(), secs(99));
    }

    #[test]
    fn a_step_survives_a_new_size_of_the_window() {
        let mut s = state();
        ready(&mut s, 90..=105);
        s.step_frame(StepDirection::Backward);
        s.drop_stills();
        assert_eq!(s.still(), None);
        s.poll_stills();
        assert_eq!(s.stills.sent.unwrap().frame, Some(99));
        assert_eq!(s.display_position_secs(), secs(99));
    }

    #[test]
    fn a_step_of_the_player_is_not_playback() {
        let mut s = state();
        s.note_step();
        s.snapshot.state = PlaybackState::Playing;
        assert!(!s.plays() && s.stills_wanted());
        s.send_cmd(PlaybackCommand::Play);
        assert!(s.plays() && !s.stills_wanted());
    }

    #[test]
    fn seeks_to_a_keyframe_aim_into_its_group() {
        let mut s = state();
        let mut seek = |at, mode| match s.player_seek(secs(at), mode) {
            PlaybackCommand::Seek { target_secs, mode } => (target_secs, mode),
            other => panic!("{other:?}"),
        };
        let inside = secs(500) - (secs(500) - secs(250)) / 8.0;
        let (at, mode) = seek(260, SeekMode::Keyframe);
        assert!((at - inside).abs() < 1e-9 && mode == SeekMode::Keyframe);
        let (at, mode) = seek(250, SeekMode::Accurate);
        assert!((at - inside).abs() < 1e-9 && mode == SeekMode::Keyframe);
        assert_eq!(
            seek(251, SeekMode::Accurate),
            (secs(251), SeekMode::Accurate)
        );
        // One that led elsewhere is not tried again.
        s.stills.misses = true;
        let exact = s.player_seek(secs(250), SeekMode::Accurate);
        assert!(matches!(
            exact,
            PlaybackCommand::Seek {
                mode: SeekMode::Accurate,
                ..
            }
        ));

        // Groups shorter than a few frames, and other containers, are left to mpv.
        let mut short = index();
        for (i, e) in short.entries.iter_mut().enumerate() {
            e.keyframe = i % 10 == 0;
        }
        assert_eq!(late_in_group(&short, 250, 0), None);
        assert_eq!(late_in_group(&index(), 251, 0), None, "not a keyframe");
        let mut s = state();
        s.snapshot.path = Some("clip.mkv".into());
        assert!(matches!(
            s.player_seek(secs(250), SeekMode::Accurate),
            PlaybackCommand::Seek {
                mode: SeekMode::Accurate,
                ..
            }
        ));
    }

    #[test]
    fn a_keyframe_seek_that_leads_elsewhere_is_repeated_exactly() {
        let mut s = state();
        s.click_seek_timeline(secs(250));
        let sent = s.stills.sent.as_mut().unwrap();
        assert!(sent.wanted && !sent.exact);
        sent.mark.at -= PATIENCE * 2;
        // The player is still on frame 100.
        s.poll_stills();
        let sent = s.stills.sent.unwrap();
        assert!(sent.exact && sent.frame == Some(250) && s.stills.misses);
    }

    #[test]
    fn a_drag_shows_the_nearest_picture() {
        let mut s = state();
        s.begin_scrub();
        s.scrubbing_seek = true;
        // Within the group the pictures follow the pointer, not the player.
        assert_eq!(s.drag_to(secs(120), 1.0), None);
        assert_eq!(s.drag_to(secs(260), 1.0), Some(SeekMode::Keyframe));
        assert_eq!(s.drag_to(secs(270), 1.0), None);
        // An exact seek for a place the pointer has left only holds up the decoder.
        let _ = s.player_seek(secs(400), SeekMode::Accurate);
        assert_eq!(s.drag_to(secs(402), 1.0), None);
        assert_eq!(s.drag_to(secs(450), 1.0), Some(SeekMode::Keyframe));

        assert_eq!(s.nearest_still(300), None, "the player's own, on frame 100");
        s.stills.small.extend((250..500).step_by(4));
        s.stills.caught = Some(301);
        ready(&mut s, 400..=410);
        for (at, still) in [
            (100, None),
            (300, Some(Still::Caught)),
            (303, Some(Still::Small(302))),
            (306, Some(Still::Small(306))),
            (404, Some(Still::Full(404))),
            (499, Some(Still::Small(498))),
        ] {
            assert_eq!(s.nearest_still(at), still, "{at}");
        }

        // Without pictures the player follows as well as it can.
        s.snapshot.fit_mode = VideoFitMode::Original;
        assert_eq!(s.drag_to(secs(455), 1.0), Some(SeekMode::Accurate));
    }

    #[test]
    fn a_resting_pointer_gets_its_exact_frame() {
        let mut s = state();
        s.begin_scrub();
        s.scrubbing_seek = true;
        s.scrub_to_adaptive(secs(180));
        assert!(s.stills.sent.is_none());
        // The UI repeats the position while the pointer rests.
        let due = s.scrub_refine_at.unwrap();
        s.scrub_to_adaptive(secs(180));
        assert_eq!(s.scrub_refine_at, Some(due));
        s.scrub_refine_at = Some(Instant::now());
        s.poll();
        let sent = s.stills.sent.unwrap();
        assert!(sent.exact && sent.frame == Some(180));

        // It is on its way: letting go needs no other seek.
        let before = sent.mark.at;
        s.end_scrub(Some(secs(180)));
        assert_eq!(s.stills.sent.unwrap().mark.at, before);
        assert!(!s.dragging() && s.stills.drag.is_none());

        // Let go elsewhere, it does.
        s.begin_scrub();
        s.scrubbing_seek = true;
        s.scrub_to_adaptive(secs(190));
        s.end_scrub(Some(secs(190)));
        assert_eq!(s.stills.sent.unwrap().frame, Some(190));
    }

    #[test]
    fn a_drag_decodes_its_group_first() {
        let mut s = state();
        s.begin_scrub();
        s.scrubbing_seek = true;
        s.scrub_to_adaptive(secs(350));
        assert_eq!(s.next_still_run(30), None, "the keyframe comes first");
        s.stills.sent = None;
        s.stills.drag.as_mut().unwrap().entered -= ENTERED;
        let run = s.next_still_run(30).unwrap();
        assert_eq!(
            (run.frames.clone(), run.every, run.small),
            (250..=498, 4, true)
        );
        // It is given up for another group, not for another frame of this one.
        s.scrub_preview_secs = secs(300);
        assert!(!s.still_run_obsolete());
        s.still_run_at(290, &[250, 254, 258], Some(280));
        assert!(s.catches_pointer(), "300 comes soon");
        s.scrub_preview_secs = secs(260);
        assert!(!s.catches_pointer());
        s.scrub_preview_secs = secs(600);
        assert!(s.still_run_obsolete());
        // Small pictures are for drags only.
        s.scrub_preview_secs = secs(300);
        s.end_scrub(Some(secs(300)));
        assert!(s.still_run_obsolete());
    }

    #[test]
    fn a_click_shows_what_the_pointer_rested_on() {
        let mut s = state();
        ready(&mut s, 80..=109);
        s.hover_timeline(secs(700));
        s.end_hover();
        assert_eq!(s.next_still_run(30), None);
        assert!(s.stills_due().unwrap() > Instant::now());
        s.stills.hover.as_mut().unwrap().1 -= HOVERS;
        assert_eq!(s.next_still_run(30).unwrap().frames, 700..=700);
        assert!(!s.still_run_obsolete());

        // Clicked before the picture is there, the player waits for it.
        s.click_seek_timeline(secs(700));
        assert!(s.stills.sent.is_none() && s.stepped_to() == Some(700));
        assert!(!s.still_run_obsolete());
        assert_eq!(s.display_position_secs(), secs(700));
        s.still_run_ended(true);
        assert_eq!(s.still(), Some(Still::Full(700)));
        assert_eq!(s.stills.sent.unwrap().frame, Some(700));

        // Clicked after that, both start at once.
        let mut s = state();
        ready(&mut s, 700..=700);
        s.click_seek_timeline(secs(700));
        s.poll_stills();
        assert_eq!(s.still(), Some(Still::Full(700)));
        assert!(s.stills.sent.is_some());

        // The pointer moved on.
        let mut s = state();
        s.hover_timeline(secs(700));
        s.stills.hover.as_mut().unwrap().1 -= HOVERS;
        assert!(s.next_still_run(30).unwrap().hover);
        s.hover_timeline(secs(710));
        assert!(s.still_run_obsolete());
        s.end_hover();
        s.end_hover();
        assert!(s.stills.hover.is_none());
    }

    #[test]
    fn runs_near_a_keyframe_start_there() {
        let s = state();
        let decode = |frames| s.still_frames(&Run::full(frames)).unwrap();
        let near = decode(270..=280);
        assert_eq!((near.first, near.times.len()), (250, 31));
        let inside = near.inside.unwrap();
        assert!(inside > secs(280) && inside < secs(499));
        let far = decode(400..=410);
        assert_eq!((far.first, far.times.len(), far.inside), (400, 11, None));
        assert!((far.gap - secs(1)).abs() < 1e-5);
        assert_eq!(decode(998..=999).times.len(), 2);
    }

    #[test]
    fn nothing_is_decoded_ahead_where_it_would_not_match() {
        let mut s = state();
        s.snapshot.tracks.push(media_core::TrackInfo {
            ff_index: None,
            demux_id: None,
            external: false,
            id: 1,
            kind: media_core::TrackKind::Subtitle,
            title: None,
            lang: None,
            codec: None,
            selected: true,
            is_default: false,
            is_forced: false,
        });
        assert!(!s.stills_wanted());
        s.snapshot.tracks.clear();
        for _ in 0..FAILURES {
            assert!(s.stills_wanted());
            assert!(s.next_still_run(30).is_some());
            s.still_run_ended(false);
        }
        assert!(!s.stills_wanted(), "it keeps failing");
        s.reset_stills();
        assert!(s.stills_wanted(), "another file");
        s.trim_mode = false;
        assert!(!s.stills_wanted());
        s.hover_timeline(secs(5));
        assert!(s.stills_wanted());
    }
}
