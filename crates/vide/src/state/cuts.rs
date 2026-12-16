use super::*;
type Marks = (usize, usize);

#[derive(Default)]
pub struct CutEditor {
    pub(super) last: Option<Marks>,
    undo: Vec<Marks>,
    redo: Vec<Marks>,
    pub ranges: Vec<(String, usize, usize)>,
    pub checked: Vec<bool>,
    pub name: String,
    pub viewport: Option<(f32, f32)>,
    pub error: Option<String>,
}

impl AppState {
    pub fn marks(&self) -> Marks {
        (self.trim_in_idx, self.trim_out_idx)
    }
    // Each open starts with the full video. Only explicitly named ranges survive a switch.
    pub(super) fn restore_cuts(&mut self) {
        self.reset_trim_bounds();
        if let (Some(path), Some(fp), Some(lib), Some(index)) = (
            &self.snapshot.path,
            self.current_fingerprint,
            &self.library,
            &self.current_index,
        ) && let Some(mut cuts) = lib.load_cuts(path, fp)
        {
            cuts.ranges.retain(|(_, a, b)| a <= b && *b < index.len());
            self.cuts.checked = vec![false; cuts.ranges.len()];
            self.cuts.ranges = cuts.ranges;
        }
        self.cuts.last = Some(self.marks());
    }
    pub fn persist_cuts(&self) {
        if let (Some(path), Some(fp), true) = (
            &self.snapshot.path,
            self.current_fingerprint,
            self.trim_bounds_set,
        ) {
            self.persist.save_cuts(
                path.clone(),
                fp,
                media_library::Cuts {
                    ranges: self.cuts.ranges.clone(),
                },
            );
        }
    }
    pub(super) fn commit_marks(&mut self) {
        if !self.trim_bounds_set || self.dragging_trim_handle {
            return;
        }
        let now = self.marks();
        if let Some(last) = self.cuts.last.replace(now)
            && last != now
        {
            if self.cuts.undo.len() == 128 {
                self.cuts.undo.remove(0);
            }
            self.cuts.undo.push(last);
            self.cuts.redo.clear();
            self.cuts.error = None;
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
        self.trim_in_idx = marks.0;
        self.trim_out_idx = marks.1;
        self.trim_bounds_set = true;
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
        let now = self.marks();
        let marks = if redo {
            self.cuts.redo.pop()
        } else {
            self.cuts.undo.pop()
        };
        if let Some(m) = marks {
            if redo {
                self.cuts.undo.push(now)
            } else {
                self.cuts.redo.push(now)
            }
            self.cuts.last = Some(m);
            self.set_marks(m);
        }
    }
    pub fn add_range(&mut self) {
        let name = self.cuts.name.trim();
        if name.is_empty() || !self.trim_bounds_set {
            return;
        }
        self.cuts
            .ranges
            .push((name.to_owned(), self.trim_in_idx, self.trim_out_idx));
        self.cuts.checked.push(true);
        self.cuts.name.clear();
        self.persist_cuts();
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
