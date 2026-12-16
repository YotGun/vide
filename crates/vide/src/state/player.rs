use super::*;
#[derive(Default)]
pub struct Player {
    pub ffmpeg_version: Option<String>,
    pub search: String,
    pub position: String,
    pub focus_input: bool,
    pub reset_menu_scroll: Option<ActivePopover>,
    pub reset_sheet_scroll: bool,
    pub reset_settings_scroll: bool,
    pub held_since: Option<Instant>,
    pub held_rate: Option<f64>,
    pub seek_origin: Option<f64>,
    pub pinned: bool,
    pub compact: bool,
    pub sleep: Option<Instant>,
    pub sleep_minutes: u64,
    pub repeat: [Option<f64>; 2],
    pub rotation: i32,
    pub remapping: Option<&'static str>,
    pub conflict: Option<String>,
    pub restore: Option<SavedPlaybackPosition>,
    pub dropped_subs: Vec<PathBuf>,
    pub capture_error: Option<String>,
    pub trigger: Option<egui::Id>,
    pub trigger_rect: Option<egui::Rect>,
    pub rendered_trigger_rect: Option<egui::Rect>,
    pub context_pos: Option<egui::Pos2>,
    pub rendered_context_pos: Option<egui::Pos2>,

    pub folder_matches: Vec<usize>,
    pub folder_filter: Option<(u64, String)>,
    pub folder_cursor: usize,
    pub folder_sort_snapshot: Vec<(String, bool)>,
    pub folder_visible_range: (usize, usize),

    pub settings_search: String,
    pub shortcuts_search: String,
    pub shortcuts_confirm_reset_until: Option<Instant>,
    pub shortcuts_jumps_expanded: bool,
    pub clear_recents_done_at: Option<Instant>,
    pub diagnostics_copied_at: Option<Instant>,
    pub focus_settings_search: bool,
}

impl AppState {
    pub fn menu(&mut self, kind: ActivePopover) {
        self.settings_open = false;
        let same = self.active_popover == kind;
        self.active_popover = if same { ActivePopover::None } else { kind };
        if self.active_popover != ActivePopover::None {
            self.ui_manually_hidden = false;
            self.poke_hud();
            self.player.focus_input = true;
            self.player.reset_menu_scroll = Some(kind);
            self.player.remapping = None;
            self.player.conflict = None;
            if kind == ActivePopover::Info {
                self.load_ffmpeg_version();
            }
            if kind == ActivePopover::Folder {
                self.player.search.clear();
                self.player.folder_filter = None;
                self.player.folder_cursor = 0;
                self.player.folder_sort_snapshot.clear();
                self.player.folder_visible_range = (0, 0);
                self.folder_sort_fade_t = 1.0;
                self.folder_sort_fading_out = false;
                self.folder_sort_reset_scroll = false;
            }
            if kind == ActivePopover::Position {
                self.player.position.clear()
            }
        }
    }

    pub fn open_context_menu(&mut self, pos: egui::Pos2) {
        self.settings_open = false;
        self.delete_confirm_open = false;
        self.player.trigger = None;
        self.player.trigger_rect = None;
        self.player.context_pos = Some(pos);
        self.active_popover = ActivePopover::ContextMenu;
        self.ui_manually_hidden = false;
        self.poke_hud();
    }

    pub fn open_settings(&mut self, category: Option<SettingsCategory>) {
        self.active_popover = ActivePopover::None;
        self.delete_confirm_open = false;
        self.player.remapping = None;
        self.player.conflict = None;
        self.player.shortcuts_confirm_reset_until = None;
        if let Some(cat) = category {
            self.set_settings_category(cat);
        }
        if !self.settings_open {
            self.player.settings_search.clear();
            self.player.shortcuts_search.clear();
            self.player.reset_settings_scroll = true;
            self.quick_draft = self.settings.quick.clone();
        }
        self.settings_open = true;
        self.ui_manually_hidden = false;
        self.poke_hud();
    }

    pub fn toggle_settings(&mut self, category: Option<SettingsCategory>) {
        if self.settings_open && (category.is_none() || category == Some(self.settings_category)) {
            self.settings_open = false;
            self.player.remapping = None;
            self.player.conflict = None;
        } else {
            self.open_settings(category);
        }
    }

    pub fn set_settings_category(&mut self, category: SettingsCategory) {
        if self.settings_category != category {
            self.settings_category = category;
            self.settings_tab_t = 0.0;
            self.settings_tab_alpha = 0.0;
            self.player.reset_settings_scroll = true;
            self.player.remapping = None;
            self.player.conflict = None;
            self.player.shortcuts_confirm_reset_until = None;
            if category == SettingsCategory::Export {
                self.quick_draft = self.settings.quick.clone();
            }
        }
    }

    pub fn open_quick(&mut self) {
        self.quick_draft = self.settings.quick.clone();
        if self.active_popover != ActivePopover::Quick {
            self.menu(ActivePopover::Quick);
        }
    }

    pub fn sort_folder(
        &mut self,
        order: navigation::FolderOrder,
        visible_snapshot: Vec<(String, bool)>,
    ) {
        if !self.folder_sort_fading_out {
            self.player.folder_sort_snapshot = visible_snapshot;
        }
        self.folder_sort_fading_out = true;
        self.folder.sort(order);
    }

    pub fn toggle_compact(&mut self) {
        if !self.is_audio_only() {
            self.player.compact = !self.player.compact;
            self.active_popover = ActivePopover::None;
            self.ui_manually_hidden = false;
            self.poke_hud();
        }
    }

    pub fn reset_player(&mut self, path: &Path) {
        self.release_space(false);
        self.player.seek_origin = None;
        self.player.repeat = [None, None];
        self.player.dropped_subs.clear();
        self.player.capture_error = None;
        self.player.restore = if self.settings.preferences.remember_tracks {
            self.library
                .as_ref()
                .and_then(|lib| lib.load_position(path).ok().flatten())
        } else {
            None
        };
        if self.player.rotation != 0 {
            self.rotate_by(-self.player.rotation);
        }
        self.send_cmd(PlaybackCommand::SetRepeat(None));
        self.send_cmd(PlaybackCommand::SetLoopFile(self.settings.loop_video));
        self.set_style();
        if self.settings.preferences.remember_tracks {
            self.send_cmd(PlaybackCommand::SetRate(
                self.player.restore.as_ref().map_or(1., |p| p.rate),
            ));
        }
    }

    pub fn set_style(&mut self) {
        let p = &self.settings.preferences;
        self.send_cmd(PlaybackCommand::SetSubtitles {
            languages: p.subtitles.clone(),
            size: p.font_size,
            position: p.position,
            outline: p.outline,
            background: p.background,
        });
    }

    pub fn rotate_by(&mut self, degrees: i32) {
        self.player.rotation = (self.player.rotation + degrees).rem_euclid(360);
        self.send_cmd(PlaybackCommand::SetRotation(self.player.rotation));
    }

    pub fn release_space(&mut self, tap: bool) {
        if let Some(rate) = self.player.held_rate.take() {
            self.send_cmd(PlaybackCommand::SetRate(rate))
        } else if self.player.held_since.is_some() && tap {
            self.toggle_play_pause()
        }
        self.player.held_since = None;
    }

    pub fn player_tick(&mut self) {
        if self
            .player
            .held_since
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(300))
            && self.player.held_rate.is_none()
            && self.snapshot.state == PlaybackState::Playing
        {
            self.player.held_rate = Some(self.snapshot.rate);
            self.send_cmd(PlaybackCommand::SetRate(2.));
        }
        if self.player.sleep.is_some_and(|at| Instant::now() >= at) {
            self.player.sleep = None;
            self.player.sleep_minutes = 0;
            self.send_cmd(PlaybackCommand::Pause);
        }
        if matches!(
            self.snapshot.state,
            PlaybackState::Playing | PlaybackState::ReadyPaused
        ) && !self.snapshot.tracks.is_empty()
        {
            if let Some(saved) = self.player.restore.take() {
                if let Some(id) = saved.audio_track
                    && self
                        .snapshot
                        .tracks
                        .iter()
                        .any(|t| t.kind == media_core::TrackKind::Audio && t.id == id)
                {
                    self.send_cmd(PlaybackCommand::SelectAudioTrack(Some(id)));
                }
                if saved.subtitle_track.is_none()
                    || self.snapshot.tracks.iter().any(|t| {
                        t.kind == media_core::TrackKind::Subtitle
                            && Some(t.id) == saved.subtitle_track
                    })
                {
                    self.send_cmd(PlaybackCommand::SelectSubtitleTrack(saved.subtitle_track));
                }
            }
            for path in std::mem::take(&mut self.player.dropped_subs) {
                self.send_cmd(PlaybackCommand::AddExternalSubtitle(path))
            }
        }
    }

    pub fn resolve_position(&self) -> Option<f64> {
        let text = self.player.position.trim();
        let dur = self.snapshot.duration_secs;
        let seconds = if let Some(n) = text.strip_suffix('%') {
            dur * n.trim().parse::<f64>().ok()? / 100.
        } else if let Some(n) = text.strip_prefix('#').or_else(|| text.strip_suffix('f')) {
            pb_secs(
                self.current_index.as_ref()?,
                n.trim().parse::<usize>().ok()?.checked_sub(1)?,
                self.playback_origin_us,
            )?
        } else {
            parse_trim_millis(text)? as f64 / 1000.
        };
        (seconds >= 0. && seconds <= dur && dur > 0.).then_some(seconds)
    }

    pub fn chapter(&mut self, next: bool) {
        let pos = self.display_position_secs();
        let chapters = &self.snapshot.chapters;
        let ch = if next {
            chapters.iter().find(|c| c.start_secs > pos + 0.01)
        } else {
            chapters.iter().rev().find(|c| c.start_secs < pos - 0.5)
        };
        if let Some(ch) = ch {
            self.click_seek_timeline(ch.start_secs)
        }
    }

    pub fn set_ab(&mut self) {
        let now = self.display_position_secs();
        self.player.repeat = match self.player.repeat {
            [Some(a), None] if now > a + 0.01 => [Some(a), Some(now)],
            [Some(_), Some(_)] => [None, None],
            _ => [Some(now), None],
        };
        self.sync_repeat();
    }

    pub fn sync_repeat(&mut self) {
        let range = if self.trim_mode {
            None
        } else {
            self.player.repeat[0].zip(self.player.repeat[1])
        };
        self.send_cmd(PlaybackCommand::SetRepeat(range));
        self.send_cmd(PlaybackCommand::SetLoopFile(
            !self.trim_mode && range.is_none() && self.settings.loop_video,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_wraps_in_both_directions_and_resets_per_file() {
        let mut s = AppState::for_ui_test();
        for (step, expected) in [(-90, 270), (90, 0), (90, 90), (-90, 0), (-90, 270)] {
            s.rotate_by(step);
            assert_eq!(s.player.rotation, expected);
        }
        s.reset_player(Path::new("next.mp4"));
        assert_eq!(s.player.rotation, 0);
    }

    #[test]
    fn hold_restores_the_previous_rate_even_on_focus_loss() {
        let mut s = AppState::for_ui_test();
        s.snapshot.state = PlaybackState::Playing;
        s.snapshot.rate = 1.25;
        s.player.held_since = Some(Instant::now());
        s.player_tick();
        assert_eq!(s.snapshot.rate, 1.25);
        s.player.held_since = Some(Instant::now() - Duration::from_millis(350));
        s.player_tick();
        assert_eq!(s.snapshot.rate, 2.);
        s.player_tick();
        s.release_space(false);
        assert_eq!(s.snapshot.rate, 1.25);
        assert!(s.player.held_since.is_none() && s.player.held_rate.is_none());
        assert!(s.toast.is_none());
    }
}
