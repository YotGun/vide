use super::*;
type Marks = (usize, usize);

/// A kept part of the video, in frames of the index (both ends included).
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// Stable for as long as the file is open; animations follow it through moves and undo.
    pub id: u32,
    pub name: Option<String>,
    pub first: usize,
    pub last: usize,
    pub include: bool,
}

impl Segment {
    pub fn holds(&self, frame: usize) -> bool {
        (self.first..=self.last).contains(&frame)
    }
}

#[derive(Clone, Default)]
struct Edit {
    segments: Vec<Segment>,
    active: u32,
}

/// Segments sorted by first frame. Empty only until the frame index arrives. The active one's
/// ends are also `AppState::trim_in_idx` and `trim_out_idx`; `place_marks` keeps both in step.
#[derive(Default)]
pub struct CutEditor {
    pub segments: Vec<Segment>,
    pub active: u32,
    next_id: u32,
    last: Option<Edit>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    saved: bool,
    /// The segment whose name is being edited, and the text so far.
    pub renaming: Option<(u32, String)>,
    pub viewport: Option<(f32, f32)>,
    pub error: Option<String>,
}

impl CutEditor {
    fn new_segment(&mut self, first: usize, last: usize) -> Segment {
        self.next_id += 1;
        Segment {
            id: self.next_id,
            name: None,
            first,
            last,
            include: true,
        }
    }

    pub fn position(&self, id: u32) -> Option<usize> {
        self.segments.iter().position(|s| s.id == id)
    }

    pub fn segment_at(&self, frame: usize) -> Option<&Segment> {
        // The active one wins where saved ranges overlap.
        self.segments
            .iter()
            .filter(|s| s.holds(frame))
            .max_by_key(|s| s.id == self.active)
    }

    /// The closest kept frame and its segment. The active one wins a tie.
    pub fn nearest(&self, frame: usize) -> Option<(u32, usize)> {
        self.segments
            .iter()
            .map(|s| (s.id, frame.clamp(s.first, s.last)))
            .min_by_key(|(id, f)| (f.abs_diff(frame), *id != self.active))
    }

    pub fn several(&self) -> bool {
        self.segments.len() > 1
    }

    /// Removed stretches between, before and after the segments.
    pub fn gaps(&self, frames: usize) -> Vec<Marks> {
        let mut gaps = Vec::new();
        let mut next = 0;
        for s in &self.segments {
            if s.first > next {
                gaps.push((next, s.first - 1));
            }
            next = next.max(s.last + 1);
        }
        if next < frames {
            gaps.push((next, frames - 1));
        }
        gaps
    }

    pub fn label(&self, i: usize) -> String {
        match &self.segments[i].name {
            Some(name) => name.clone(),
            None => format!("SEGMENT {}", i + 1),
        }
    }

    /// Segments that play and export, in order. The only one always counts.
    pub fn included(&self) -> impl Iterator<Item = &Segment> {
        let all = !self.several();
        self.segments.iter().filter(move |s| s.include || all)
    }
}

impl AppState {
    pub fn marks(&self) -> Marks {
        (self.trim_in_idx, self.trim_out_idx)
    }

    /// Move the active segment's ends. Every change of the marks goes through here.
    pub(super) fn place_marks(&mut self, first: usize, last: usize) {
        self.trim_in_idx = first;
        self.trim_out_idx = last;
        self.trim_bounds_set = true;
        let active = self.cuts.active;
        match self.cuts.segments.iter_mut().find(|s| s.id == active) {
            Some(s) => (s.first, s.last) = (first, last),
            None => {
                let s = self.cuts.new_segment(first, last);
                self.cuts.active = s.id;
                self.cuts.segments = vec![s];
            }
        }
    }

    /// How far the active segment can grow before it meets a neighbour.
    pub fn mark_limits(&self) -> Marks {
        let end = self
            .current_index
            .as_ref()
            .map_or(0, |i| i.len().saturating_sub(1));
        let (first, last) = self.marks();
        let others = || {
            self.cuts
                .segments
                .iter()
                .filter(|s| s.id != self.cuts.active)
        };
        let lo = others()
            .filter(|s| s.last < first)
            .map(|s| s.last + 1)
            .max()
            .unwrap_or(0);
        let hi = others()
            .filter(|s| s.first > last)
            .map(|s| s.first - 1)
            .min()
            .unwrap_or(end);
        (lo, hi)
    }

    // Each open starts with the full video. An edit with several segments or a name survives a
    // switch; one plain selection does not.
    pub(super) fn restore_cuts(&mut self) {
        self.reset_trim_bounds();
        if let (Some(path), Some(fp), Some(lib), Some(index)) = (
            &self.snapshot.path,
            self.current_fingerprint,
            &self.library,
            &self.current_index,
        ) && let Some(saved) = lib.load_cuts(path, fp)
        {
            // Rows written before segments existed hold named ranges only.
            let mut parts = saved.segments;
            if parts.is_empty() {
                parts = saved
                    .ranges
                    .into_iter()
                    .map(|(name, first, last)| media_library::SavedSegment {
                        name: Some(name),
                        first,
                        last,
                        include: true,
                    })
                    .collect();
            }
            let frames = index.len();
            let mut active = None;
            let mut segments = Vec::new();
            for (i, p) in parts.into_iter().enumerate() {
                if p.first > p.last || p.last >= frames {
                    continue;
                }
                let mut s = self.cuts.new_segment(p.first, p.last);
                s.name = p.name;
                s.include = p.include;
                if i == saved.active {
                    active = Some(s.id);
                }
                segments.push(s);
            }
            segments.sort_by_key(|s| (s.first, s.last));
            if let Some(first) = segments.first() {
                let id = active.unwrap_or(first.id);
                self.cuts.saved = true;
                self.cuts.segments = segments;
                self.activate(id);
            }
        }
        self.cuts.last = Some(self.edit());
    }

    /// The state the first undo goes back to.
    pub(super) fn note_first_edit(&mut self) {
        if self.cuts.last.is_none() {
            self.cuts.last = Some(self.edit());
        }
    }

    fn edit(&self) -> Edit {
        Edit {
            segments: self.cuts.segments.clone(),
            active: self.cuts.active,
        }
    }

    pub fn persist_cuts(&mut self) {
        let (Some(path), Some(fp), true) = (
            self.snapshot.path.clone(),
            self.current_fingerprint,
            self.trim_bounds_set,
        ) else {
            return;
        };
        let keep = self.cuts.several() || self.cuts.segments.iter().any(|s| s.name.is_some());
        if !keep && !self.cuts.saved {
            return;
        }
        self.cuts.saved = keep;
        let saved = if keep {
            self.saved_cuts()
        } else {
            Default::default()
        };
        self.persist.save_cuts(path, fp, saved);
    }

    fn saved_cuts(&self) -> media_library::Cuts {
        let mut saved = media_library::Cuts::default();
        for (i, s) in self.cuts.segments.iter().enumerate() {
            // Older versions read the ranges.
            saved.ranges.push((self.cuts.label(i), s.first, s.last));
            saved.segments.push(media_library::SavedSegment {
                name: s.name.clone(),
                first: s.first,
                last: s.last,
                include: s.include,
            });
        }
        saved.active = self.cuts.position(self.cuts.active).unwrap_or(0);
        saved
    }

    /// Record a finished change as one undo step. A drag is recorded when it ends.
    pub(super) fn commit_marks(&mut self) {
        if !self.trim_bounds_set || self.dragging_trim_handle {
            return;
        }
        let now = self.edit();
        if let Some(last) = self.cuts.last.replace(now)
            && last.segments != self.cuts.segments
        {
            if self.cuts.undo.len() == 128 {
                self.cuts.undo.remove(0);
            }
            self.cuts.undo.push(last);
            self.cuts.redo.clear();
            self.cuts.error = None;
            self.persist_cuts();
        }
    }

    pub fn set_marks(&mut self, marks: Marks) {
        if self
            .current_index
            .as_ref()
            .is_none_or(|idx| marks.0 > marks.1 || marks.1 >= idx.len())
        {
            return;
        }
        let (lo, hi) = self.mark_limits();
        if marks.1 < lo || marks.0 > hi {
            return;
        }
        self.place_marks(marks.0.max(lo), marks.1.min(hi));
        self.recompute_export_plan();
    }

    pub fn can_undo_trim(&self) -> bool {
        !self.cuts.undo.is_empty()
    }
    pub fn can_redo_trim(&self) -> bool {
        !self.cuts.redo.is_empty()
    }
    pub fn undo_trim(&mut self, redo: bool) {
        if !self.trim_mode || self.dragging_trim_handle {
            return;
        }
        let now = self.edit();
        let edit = if redo {
            self.cuts.redo.pop()
        } else {
            self.cuts.undo.pop()
        };
        let Some(edit) = edit else { return };
        if redo {
            self.cuts.undo.push(now)
        } else {
            self.cuts.redo.push(now)
        }
        self.cuts.renaming = None;
        self.cuts.segments = edit.segments;
        self.activate(edit.active);
        self.cuts.last = Some(self.edit());
        self.persist_cuts();
        self.recompute_export_plan();
    }

    /// Make a segment the one the handles, IN, OUT and Delete act on.
    pub fn activate(&mut self, id: u32) {
        let i = self.cuts.position(id).unwrap_or(0);
        let Some(s) = self.cuts.segments.get(i) else {
            return;
        };
        self.cuts.active = s.id;
        self.last_pointer_activity = Instant::now();
        self.trim_in_idx = s.first;
        self.trim_out_idx = s.last;
        if let Some(last) = &mut self.cuts.last {
            last.active = s.id;
        }
        self.reveal_active();
    }

    /// Pan a zoomed timeline just enough to show the active segment's start.
    fn reveal_active(&mut self) {
        let Some((lo, hi)) = self.cuts.viewport else {
            return;
        };
        let (a, b) = (self.trim_in_idx as f32, self.trim_out_idx as f32);
        if b < lo || a > hi {
            let end = self
                .current_index
                .as_ref()
                .map_or(0., |i| i.len().saturating_sub(1) as f32);
            let width = hi - lo;
            let left = (a - width * 0.15).clamp(0., (end - width).max(0.));
            self.cuts.viewport = Some((left, left + width));
        }
    }

    /// Activate a segment and show its first frame.
    pub fn go_to_segment(&mut self, id: u32) {
        self.activate(id);
        self.recompute_export_plan();
        self.jump_mark(false);
    }

    /// The segment before or after the active one.
    pub fn neighbour(&self, forward: bool) -> Option<u32> {
        let i = self.cuts.position(self.cuts.active)?;
        let i = if forward { i + 1 } else { i.checked_sub(1)? };
        self.cuts.segments.get(i).map(|s| s.id)
    }

    pub fn step_segment(&mut self, forward: bool) {
        if let Some(id) = self.neighbour(forward) {
            self.go_to_segment(id);
        }
    }

    pub fn playhead_frame(&self) -> Option<usize> {
        let idx = self.current_index.as_ref().filter(|i| !i.is_empty())?;
        let frame = frame_at(idx, self.display_position_secs(), self.playback_origin_us)
            .unwrap_or(self.current_frame_idx);
        Some(frame.min(idx.len() - 1))
    }

    /// The segment a split would divide, with the first frame of its right half.
    fn split_point(&self) -> Option<(usize, usize)> {
        let frame = self.playhead_frame().filter(|_| self.trim_bounds_set)?;
        let s = self.cuts.segment_at(frame).filter(|s| frame > s.first)?;
        Some((self.cuts.position(s.id)?, frame))
    }

    pub fn can_split(&self) -> bool {
        self.split_point().is_some()
    }

    pub fn split_segment(&mut self) {
        let Some((i, frame)) = self.split_point() else {
            return;
        };
        let mut right = self.cuts.new_segment(frame, self.cuts.segments[i].last);
        right.include = self.cuts.segments[i].include;
        let new = right.id;
        self.cuts.segments[i].last = frame - 1;
        self.cuts.segments.insert(i + 1, right);
        self.activate(new);
        self.recompute_export_plan();
    }

    /// The removed stretch a new segment would fill: the next one after the active segment,
    /// starting over from the beginning.
    pub fn next_gap(&self) -> Option<Marks> {
        let gaps = self.cuts.gaps(self.current_index.as_ref()?.len());
        gaps.iter()
            .find(|g| g.0 > self.trim_out_idx)
            .or(gaps.first())
            .copied()
            .filter(|_| self.trim_bounds_set)
    }

    pub fn add_segment(&mut self, (first, last): Marks) {
        let s = self.cuts.new_segment(first, last);
        let id = s.id;
        let i = self.cuts.segments.partition_point(|s| s.first < first);
        self.cuts.segments.insert(i, s);
        self.go_to_segment(id);
    }

    pub fn fill_next_gap(&mut self) {
        if let Some(gap) = self.next_gap() {
            self.add_segment(gap);
        }
    }

    pub fn can_remove_segment(&self) -> bool {
        self.cuts.several()
    }

    pub fn remove_segment(&mut self, id: u32) {
        if !self.can_remove_segment() || self.dragging_trim_handle {
            return;
        }
        let Some(i) = self.cuts.position(id) else {
            return;
        };
        let gone = self.cuts.segments.remove(i);
        if self.cuts.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
            self.cuts.renaming = None;
        }
        // The only one left always exports; don't leave it switched off behind a hidden box.
        if let [only] = self.cuts.segments.as_mut_slice() {
            only.include = true;
        }
        if id == self.cuts.active {
            let distance = |s: &Segment| {
                if s.first > gone.last {
                    s.first - gone.last
                } else {
                    gone.first.saturating_sub(s.last)
                }
            };
            let nearest = self.cuts.segments.iter().min_by_key(|s| distance(s));
            let Some((id, first, last)) = nearest.map(|s| (s.id, s.first, s.last)) else {
                return;
            };
            self.activate(id);
            // Leave the removed footage for the edge that now takes its place.
            if self.playhead_frame().is_some_and(|f| gone.holds(f))
                && self.snapshot.state != PlaybackState::Playing
            {
                let edge = if first > gone.last { first } else { last };
                self.seek_to_frame(edge, SeekMode::Accurate);
            }
        }
        self.recompute_export_plan();
    }

    pub fn include_segment(&mut self, id: u32, include: bool) {
        if let Some(i) = self.cuts.position(id) {
            self.cuts.segments[i].include = include;
            self.recompute_export_plan();
        }
    }

    /// Store the name being edited. An empty name goes back to the segment's number.
    pub fn finish_segment_name(&mut self) {
        let Some((id, text)) = self.cuts.renaming.take() else {
            return;
        };
        if let Some(i) = self.cuts.position(id) {
            let text = text.trim();
            self.cuts.segments[i].name = (!text.is_empty()).then(|| text.to_owned());
            self.commit_marks();
        }
    }

    fn last_frame(&self) -> Option<usize> {
        self.current_index.as_ref()?.len().checked_sub(1)
    }

    pub fn can_start_over(&self) -> bool {
        self.cuts.several()
            || self
                .last_frame()
                .is_some_and(|end| self.marks() != (0, end))
            || self.cuts.segments.iter().any(|s| s.name.is_some())
    }

    /// One segment over the whole video again.
    pub fn start_over(&mut self) {
        let Some(end) = self.last_frame() else {
            return;
        };
        // The active one stays and grows; its handles glide out to the ends.
        let id = self.cuts.active;
        let Some(i) = self.cuts.position(id) else {
            return;
        };
        let mut s = self.cuts.segments.swap_remove(i);
        (s.first, s.last, s.name, s.include) = (0, end, None, true);
        self.cuts.segments = vec![s];
        self.cuts.renaming = None;
        self.cuts.viewport = None;
        self.activate(id);
        self.recompute_export_plan();
    }

    /// Frame ranges that play and export, with touching and overlapping ones merged.
    pub fn kept_ranges(&self) -> Vec<Marks> {
        let mut out: Vec<Marks> = Vec::new();
        for s in self.cuts.included() {
            match out.last_mut() {
                Some(prev) if s.first <= prev.1 + 1 => prev.1 = prev.1.max(s.last),
                _ => out.push((s.first, s.last)),
            }
        }
        if out.is_empty() {
            // Nothing is switched on: preview the segment being worked on.
            out.push(self.marks());
        }
        out
    }

    /// Kept ranges as playback times of their first and last frames.
    pub(super) fn kept_secs(&self) -> Vec<(f64, f64)> {
        let Some(idx) = self
            .current_index
            .as_ref()
            .filter(|i| !i.is_empty() && self.trim_bounds_set)
        else {
            return self.trim_bounds_secs().into_iter().collect();
        };
        let at = |f: usize| pb_secs(idx, f.min(idx.len() - 1), self.playback_origin_us);
        self.kept_ranges()
            .into_iter()
            .filter_map(|(a, b)| Some((at(a)?, at(b)?)))
            .collect()
    }

    /// Included segments, ready to export.
    pub fn export_selections(&self) -> Vec<TrimSelection> {
        if !self.trim_bounds_set {
            return self.selection_for(self.marks()).into_iter().collect();
        }
        self.cuts
            .included()
            .filter_map(|s| self.selection_for((s.first, s.last)))
            .collect()
    }

    /// Frames, length in microseconds, and number of files an export would write.
    pub fn export_totals(&self) -> (usize, i64, usize) {
        let mut parts = self.export_selections();
        let mut files = parts.len();
        if self.settings.quick.join {
            parts = ffmpeg_worker::merge_spans(&parts);
            files = files.min(1);
        }
        (
            parts.iter().map(|s| s.frame_count()).sum(),
            parts.iter().map(|s| s.duration_us()).sum(),
            files,
        )
    }

    pub fn jump_mark(&mut self, out: bool) {
        if !self.trim_bounds_set {
            return;
        }
        self.send_cmd(PlaybackCommand::Pause);
        self.seek_to_frame(
            if out {
                self.trim_out_idx
            } else {
                self.trim_in_idx
            },
            SeekMode::Accurate,
        );
    }
    pub fn fit_cut(&mut self) {
        if let Some(index) = &self.current_index {
            let end = index.len().saturating_sub(1) as f32;
            let pad = ((self.trim_out_idx - self.trim_in_idx) as f32 * 0.08).max(4.);
            let a = (self.trim_in_idx as f32 - pad).max(0.);
            let b = (self.trim_out_idx as f32 + pad).min(end);
            self.cuts.viewport = (b - a < end).then_some((a, b));
        }
    }
    pub fn zoom_timeline(&mut self, cursor: f32, zoom: f32, pan: f32) {
        let Some(index) = &self.current_index else {
            return;
        };
        let end = index.len().saturating_sub(1) as f32;
        if end <= 4. {
            return;
        }
        let (lo, hi) = self.cuts.viewport.unwrap_or((0., end));
        let width = ((hi - lo) * zoom).clamp(4., end);
        let left = (lo + (hi - lo - width) * cursor + width * pan).clamp(0., end - width);
        self.cuts.viewport = (width < end).then_some((left, left + width));
    }
    // Evaluate the closest viable pair by timestamp, including the OUT+1 packet.
    // Ask the same planner as Native with edit lists off before offering the snap.
    pub fn snap_suggestion(&self) -> Option<(Marks, i64, i64)> {
        let idx = self.current_index.as_ref()?;
        if !idx.reliable || idx.is_empty() {
            return None;
        }
        let (a, b) = self.marks();
        let start = idx.timestamp(a)?.to_micros();
        let end = idx.exclusive_end(b)?.to_micros();
        let mut best = None;
        for i in [
            idx.last_keyframe_at_or_before(a),
            idx.first_keyframe_at_or_after(a),
        ]
        .into_iter()
        .flatten()
        {
            let target = b.max(i);
            let before = idx
                .last_keyframe_at_or_before(target + 1)
                .and_then(|j| j.checked_sub(1));
            let after = idx
                .first_keyframe_at_or_after(target + 1)
                .map(|j| j - 1)
                .unwrap_or(idx.len() - 1);
            for j in [Some(target), before, Some(after)]
                .into_iter()
                .flatten()
                .filter(|j| *j >= i && idx.is_copy_eligible_end(*j))
            {
                let da = idx.timestamp(i)?.to_micros() - start;
                let db = idx.exclusive_end(j)?.to_micros() - end;
                let weight = da.abs() + db.abs();
                if best.is_none_or(|(w, _, _, _)| weight < w) {
                    best = Some((weight, (i, j), da, db))
                }
            }
        }
        let (_, marks, da, db) = best?;
        let (lo, hi) = self.mark_limits();
        if marks.0 < lo || marks.1 > hi {
            return None;
        }
        let sel = self.selection_for(marks)?;
        let mut opts = self.current_export_options();
        opts.requested_mode = RequestedExportMode::Native;
        opts.edit_list = false;
        let plan = plan_export(
            &sel,
            idx,
            self.current_probe.as_ref(),
            &opts,
            &self.capabilities,
            &self.encoders,
            self.export_hw_encoders(),
        );
        (plan.mode == media_core::ExportMode::Copy).then_some((marks, da, db))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 300 frames at 30 fps, a keyframe every second, in Trim.
    fn state() -> AppState {
        crate::ui::landing_tests::trim_test_state()
    }

    fn parts(s: &AppState) -> Vec<Marks> {
        s.cuts.segments.iter().map(|s| (s.first, s.last)).collect()
    }

    fn at(s: &mut AppState, frame: usize) {
        s.seek_display_lock = None;
        s.snapshot.position_secs = frame as f64 / 30.0;
    }

    #[test]
    fn split_add_and_delete_keep_order_and_undo_one_step_at_a_time() {
        let mut s = state();
        assert!(!s.can_split() && !s.can_remove_segment() && s.next_gap().is_none());
        at(&mut s, 100);
        s.split_segment();
        assert_eq!(parts(&s), [(0, 99), (100, 299)]);
        assert_eq!(s.marks(), (100, 299));
        // The first frame of a segment has nothing to its left to split off.
        assert!(!s.can_split());
        at(&mut s, 200);
        s.split_segment();
        assert_eq!(parts(&s), [(0, 99), (100, 199), (200, 299)]);
        s.step_segment(false);
        assert_eq!(s.marks(), (100, 199));
        s.remove_segment(s.cuts.active);
        assert_eq!(parts(&s), [(0, 99), (200, 299)]);
        assert_eq!(s.cuts.label(1), "SEGMENT 2");
        assert_eq!(s.next_gap(), Some((100, 199)));
        s.fill_next_gap();
        assert_eq!(parts(&s), [(0, 99), (100, 199), (200, 299)]);
        assert_eq!(s.marks(), (100, 199));
        for want in [2, 3, 2, 1] {
            s.undo_trim(false);
            assert_eq!(s.cuts.segments.len(), want);
        }
        assert!(!s.can_undo_trim());
        for want in [2, 3, 2, 3] {
            s.undo_trim(true);
            assert_eq!(s.cuts.segments.len(), want);
        }
        s.start_over();
        assert_eq!(parts(&s), [(0, 299)]);
        assert!(!s.can_start_over());
        s.remove_segment(s.cuts.active);
        assert_eq!(parts(&s), [(0, 299)], "the only segment stays");
        s.undo_trim(false);
        assert_eq!(s.cuts.segments.len(), 3);
    }

    #[test]
    fn in_and_out_act_on_the_segment_at_the_playhead() {
        let mut s = state();
        s.set_marks((20, 80));
        s.fill_next_gap();
        assert_eq!(parts(&s), [(20, 80), (81, 299)]);
        // I, O, N, I, O collects clips without looking at the segments.
        at(&mut s, 120);
        s.set_trim_in_to_current();
        at(&mut s, 160);
        s.set_trim_out_to_current();
        assert_eq!(parts(&s), [(20, 80), (120, 160)]);
        // In removed footage IN pulls the next start back and OUT the previous end forward.
        at(&mut s, 100);
        s.set_trim_in_to_current();
        assert_eq!(parts(&s), [(20, 80), (100, 160)]);
        at(&mut s, 90);
        s.set_trim_out_to_current();
        assert_eq!(parts(&s), [(20, 90), (100, 160)]);
        assert_eq!(s.marks(), (20, 90));
        // Past every segment a new one starts.
        at(&mut s, 200);
        s.set_trim_in_to_current();
        assert_eq!(parts(&s), [(20, 90), (100, 160), (200, 299)]);
        // Drags stop at the neighbours, typed times inside one are refused.
        s.activate(s.cuts.segments[1].id);
        s.drag_trim_in(5);
        assert_eq!(s.marks().0, 91);
        s.drag_trim_out(290);
        assert_eq!(s.marks().1, 199);
        s.commit_trim_time(false, "00:01.000");
        assert!(s.cuts.error.is_some());
        assert_eq!(s.marks(), (91, 199));
    }

    #[test]
    fn playback_and_export_agree_on_what_is_kept() {
        let mut s = state();
        s.set_marks((20, 80));
        s.fill_next_gap();
        s.set_marks((120, 160));
        s.fill_next_gap();
        assert_eq!(parts(&s), [(20, 80), (120, 160), (161, 299)]);
        // Touching parts play through.
        assert_eq!(s.kept_ranges(), [(20, 80), (120, 299)]);
        s.settings.quick.join = true;
        assert_eq!(s.export_totals(), (61 + 180, 241 * 1_000_000 / 30, 1));
        s.settings.quick.join = false;
        assert_eq!(s.export_totals().2, 3);
        assert_eq!(s.longest_export_us(), 139 * 1_000_000 / 30);
        s.include_segment(s.cuts.segments[1].id, false);
        assert_eq!(s.kept_ranges(), [(20, 80), (161, 299)]);
        assert_eq!(s.export_selections().len(), 2);
        // Deleting down to one leaves nothing switched off.
        s.remove_segment(s.cuts.segments[2].id);
        s.remove_segment(s.cuts.segments[0].id);
        assert_eq!(s.export_selections().len(), 1);
        assert!(s.cuts.segments[0].include);
    }

    #[test]
    fn segments_persist_and_older_saved_ranges_load() {
        let lib = MediaLibrary::open_in_memory().unwrap();
        let path = PathBuf::from("clip.mp4");
        let fp = FileFingerprint {
            size: 1,
            modified_unix_secs: 2,
        };
        let mut s = state();
        s.current_fingerprint = Some(fp);
        s.set_marks((20, 80));
        s.fill_next_gap();
        s.cuts.renaming = Some((s.cuts.segments[0].id, "Intro".into()));
        s.finish_segment_name();
        s.include_segment(s.cuts.segments[0].id, false);
        lib.save_clip_state(&path, fp, Some(&s.saved_cuts()), None)
            .unwrap();
        let mut again = state();
        again.current_fingerprint = Some(fp);
        again.library = Some(lib);
        again.restore_cuts();
        assert_eq!(parts(&again), [(20, 80), (81, 299)]);
        assert_eq!(again.marks(), (81, 299));
        assert_eq!(again.cuts.label(0), "Intro");
        assert!(!again.cuts.segments[0].include);
        assert!(!again.can_undo_trim());

        // Ranges from 0.4 may overlap; they load as they were.
        let old: media_library::Cuts =
            serde_json::from_str(r#"{"ranges":[["b",50,150],["a",10,99],["broken",9,900]]}"#)
                .unwrap();
        again
            .library
            .as_ref()
            .unwrap()
            .save_clip_state(&path, fp, Some(&old), None)
            .unwrap();
        again.restore_cuts();
        assert_eq!(parts(&again), [(10, 99), (50, 150)]);
        assert_eq!(again.kept_ranges(), [(10, 150)]);
        assert_eq!(again.cuts.label(0), "a");
    }
}
