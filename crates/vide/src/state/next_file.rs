//! The file the user is likely to go to next. The player opens it ahead, so that going there
//! takes no time.
use super::*;
use media_core::PlaybackError;

/// The open file gets this long to itself first.
const SETTLE: Duration = Duration::from_millis(100);
/// How long it stays open after the last sign of the user. It takes memory.
const KEEP: Duration = Duration::from_secs(60);
/// With this many seconds left to play, the next file is about to follow by itself.
const NEARLY_OVER: f64 = 10.0;

#[derive(Default)]
pub struct NextFile {
    /// The user went to the previous file last, not to the next one.
    backwards: bool,
    /// When the open file had its first picture.
    settling: Option<Instant>,
    /// The file last asked for, and whether the player could take it and has all it needs.
    asked: Option<(PathBuf, bool)>,
}

impl AppState {
    /// Another file is about to be opened.
    pub(super) fn leave_next_file(&mut self) {
        self.next_file.settling = None;
        self.next_file.asked = None;
    }

    pub(super) fn go_backwards(&mut self, backwards: bool) {
        self.next_file.backwards = backwards;
    }

    fn auto_advances(&self) -> bool {
        self.settings.auto_advance_folder
            && !self.trim_mode
            && !self.settings.loop_video
            && self.player.repeat[1].is_none()
    }

    /// Where the user is likely to go next.
    fn likely_file(&self, nearly_over: bool) -> Option<&PathBuf> {
        let current = self.snapshot.path.as_ref()?;
        let wrap = self.settings.wrap_folder_navigation;
        let (next, previous) = (self.folder.next(wrap), self.folder.previous(wrap));
        let likely = if nearly_over {
            next
        } else if self.next_file.backwards {
            previous.or(next)
        } else {
            next.or(previous)
        };
        likely.filter(|path| *path != current)
    }

    fn last_sign_of_user(&self) -> Instant {
        self.last_pointer_move.max(self.last_pointer_activity)
    }

    /// Called after every frame. `add_core` sets up what the player needs to have one more file
    /// open. Returns whether it has started with another one.
    pub fn open_ahead(
        &mut self,
        add_core: impl FnOnce(&MpvBackend) -> Result<(), PlaybackError>,
    ) -> bool {
        let Some(backend) = self.backend.clone() else {
            return false;
        };
        if !self.is_video_view_active() {
            if !self.loading_from_landing {
                backend.unprepare();
            }
            return false;
        }
        if self.switching_video {
            return false;
        }
        backend.close_last();
        let settling = *self.next_file.settling.get_or_insert_with(Instant::now);
        if settling.elapsed() < SETTLE {
            return false;
        }
        let left = self.snapshot.duration_secs - self.snapshot.position_secs;
        let nearly_over = left < NEARLY_OVER
            && self.auto_advances()
            && self.snapshot.state == PlaybackState::Playing;
        if !nearly_over && self.last_sign_of_user().elapsed() >= KEEP {
            backend.unprepare();
            self.next_file.asked = None;
            return false;
        }
        if self.trim_mode {
            // Decoding ahead for steps and drags needs the memory.
            backend.unprepare();
            self.next_file.asked = None;
            return false;
        }
        if self.dragging() || self.player_moves() {
            return false;
        }
        let Some(path) = self.likely_file(nearly_over) else {
            backend.unprepare();
            return false;
        };
        if let Some((asked, taken)) = &self.next_file.asked
            && asked == path
            && (!taken || backend.has_prepared())
        {
            // With that done, keep a core free for any other file the user may open.
            if *taken
                && backend.is_prepared()
                && !backend.has_all_cores()
                && let Err(e) = add_core(&backend)
            {
                tracing::warn!("cannot keep a core free: {e}");
                self.next_file.asked = Some((path.clone(), false));
            }
            return false;
        }
        let path = path.clone();
        let start = self.resume_secs(&path);
        let ready = if backend.can_prepare() {
            Ok(())
        } else {
            add_core(&backend)
        };
        let result =
            ready.and_then(|()| backend.prepare(&ffmpeg_worker::clean_display_path(&path), start));
        if let Err(e) = &result {
            tracing::warn!("cannot open {} ahead: {e}", path.display());
        }
        self.next_file.asked = Some((path, result.is_ok()));
        true
    }

    /// When `open_ahead` has something to do, even if nothing else happens.
    pub(super) fn next_file_due(&self) -> Option<Instant> {
        if !self.is_video_view_active() || self.switching_video {
            return None;
        }
        let settled = self.next_file.settling? + SETTLE;
        if settled > Instant::now() {
            return Some(settled);
        }
        self.next_file.asked.as_ref()?;
        Some(self.last_sign_of_user() + KEEP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a.mp4, b.mp4, c.mp4 and so on, and one of them open.
    fn folder(test: &str, files: usize, open: usize) -> AppState {
        let dir = std::env::temp_dir().join(format!("vide_{test}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<_> = ('a'..)
            .take(files)
            .map(|name| dir.join(name.to_string()).with_extension("mp4"))
            .collect();
        for path in &paths {
            std::fs::write(path, "").unwrap();
        }
        let mut s = AppState::for_ui_test();
        s.folder.open_explicit_list(paths.clone());
        std::fs::remove_dir_all(dir).unwrap();
        s.folder.select(&paths[open]);
        s.snapshot.path = Some(paths[open].clone());
        s.settings.wrap_folder_navigation = false;
        s
    }

    fn name(path: Option<&PathBuf>) -> Option<&str> {
        path?.file_stem()?.to_str()
    }

    fn likely(s: &AppState) -> Option<&str> {
        name(s.likely_file(false))
    }

    #[test]
    fn the_likely_file_lies_in_the_direction_of_travel() {
        let mut s = folder("travel", 3, 1);
        assert_eq!(likely(&s), Some("c"));
        s.go_backwards(true);
        assert_eq!(likely(&s), Some("a"));
        // The file that follows by itself is always the next one.
        assert_eq!(name(s.likely_file(true)), Some("c"));
    }

    #[test]
    fn at_the_ends_of_the_folder_it_is_the_other_one() {
        let mut s = folder("last", 3, 2);
        assert_eq!(likely(&s), Some("b"));
        assert_eq!(name(s.likely_file(true)), None);
        s = folder("first", 3, 0);
        s.go_backwards(true);
        assert_eq!(likely(&s), Some("b"));
    }

    #[test]
    fn a_lone_file_leads_nowhere() {
        let mut s = folder("lone", 1, 0);
        for wrap in [false, true] {
            s.settings.wrap_folder_navigation = wrap;
            assert_eq!(likely(&s), None);
        }
    }

    #[test]
    fn it_waits_for_the_open_file_and_goes_when_the_user_is_away() {
        let mut s = folder("due", 3, 1);
        assert_eq!(s.next_file_due(), None);
        s.next_file.settling = Some(Instant::now());
        let soon = s.next_file_due().unwrap();
        assert!(soon <= Instant::now() + SETTLE);
        s.next_file.settling = Some(Instant::now() - SETTLE * 2);
        assert_eq!(s.next_file_due(), None);
        s.next_file.asked = Some(("c.mp4".into(), true));
        assert_eq!(s.next_file_due(), Some(s.last_sign_of_user() + KEEP));
        s.leave_next_file();
        assert_eq!(s.next_file_due(), None);
    }
}
