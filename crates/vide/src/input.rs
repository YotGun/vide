use super::*;
pub const PLAY: &str = "Play / pause (hold for 2×)";
// The command name is also its stable preference key. The same table powers
// dispatch, conflict checking, and the shortcut reference.
pub const KEYS: &[(&str, &str)] = &[
    ("Open file", "Ctrl+O"),
    (PLAY, "Space"),
    ("Back", "Left"),
    ("Forward", "Right"),
    ("Back further", "Shift+Left"),
    ("Forward further", "Shift+Right"),
    ("Previous frame", ","),
    ("Next frame", "."),
    ("Volume up", "Up"),
    ("Volume down", "Down"),
    ("Mute", "M"),
    ("Slower", "["),
    ("Faster", "]"),
    ("Normal speed", "Backspace"),
    ("Fullscreen", "F"),
    ("Cycle fit", "A"),
    ("Subtitles", "V"),
    ("Loop file", "L"),
    ("A–B repeat", "B"),
    ("Undo seek", "Ctrl+Backspace"),
    ("Save frame", "S"),
    ("Copy frame", "Ctrl+C"),
    ("Copy timestamp", "Ctrl+Shift+C"),
    ("Go to", "Ctrl+G"),
    ("Pin window", "Ctrl+P"),
    ("Picture in picture", "P"),
    ("Folder", "Ctrl+Tab"),
    ("Previous file", "PageUp"),
    ("Next file", "PageDown"),
    ("Previous chapter", "Shift+PageUp"),
    ("Next chapter", "Shift+PageDown"),
    ("Chapters", "C"),
    ("Media info", "Ctrl+I"),
    ("Settings", "Ctrl+,"),
    ("Tracks", "Ctrl+T"),
    ("Reveal source", "Ctrl+R"),
    ("Delete file", "Delete"),
    ("Trim", "T"),
    ("Set IN", "I"),
    ("Set OUT", "O"),
    ("Jump to IN", "Shift+I"),
    ("Jump to OUT", "Shift+O"),
    ("Split segment", "X"),
    ("New segment", "N"),
    ("Previous segment", "Shift+,"),
    ("Next segment", "Shift+."),
    ("Undo trim", "Ctrl+Z"),
    ("Redo trim", "Ctrl+Y"),
    ("Trim tools", "Ctrl+U"),
    ("Fit selection", "Shift+F"),
    ("Full timeline", "Shift+R"),
    ("Export clip", "Ctrl+E"),
    ("Quick export", "Ctrl+Shift+E"),
    ("Queue", "Ctrl+J"),
    ("Shortcut reference", "Shift+/"),
    ("Window 25%", "Alt+\x60"),
    ("Window 50%", "Alt+1"),
    ("Window 100%", "Alt+2"),
    ("Window 200%", "Alt+3"),
    ("Fit window", "Alt+4"),
    ("Jump to 0%", "0"),
    ("Jump to 10%", "1"),
    ("Jump to 20%", "2"),
    ("Jump to 30%", "3"),
    ("Jump to 40%", "4"),
    ("Jump to 50%", "5"),
    ("Jump to 60%", "6"),
    ("Jump to 70%", "7"),
    ("Jump to 80%", "8"),
    ("Jump to 90%", "9"),
];

/// Move a key saved under this command's name before 0.5.0 to its present one.
pub fn rename_bindings(bindings: &mut std::collections::BTreeMap<String, String>) {
    let old = |name: &String| name.starts_with("Play / pause") && name != PLAY;
    if let Some(name) = bindings.keys().find(|n| old(n)).cloned()
        && let Some(key) = bindings.remove(&name)
    {
        bindings.entry(PLAY.into()).or_insert(key);
    }
}

pub fn binding<'a>(state: &'a AppState, name: &str, default: &'a str) -> &'a str {
    state
        .settings
        .preferences
        .bindings
        .get(name)
        .map(String::as_str)
        .unwrap_or(default)
}
pub fn label_for(state: &AppState, command: &str) -> Option<String> {
    let &(name, default) = KEYS.iter().find(|&&(name, _)| name == command)?;
    Some(display(binding(state, name, default)).to_uppercase())
}

pub fn display(chord: &str) -> String {
    if chord == "Shift+/" {
        return "?".into();
    }
    if cfg!(target_os = "macos") {
        chord.replace("Ctrl+", "Cmd+").replace("Alt+", "Option+")
    } else {
        chord.to_owned()
    }
}

fn chord(key: KeyCode, mods: ModifiersState) -> Option<String> {
    use KeyCode::*;
    if mods.super_key() && !cfg!(target_os = "macos") {
        return None;
    }
    let name = match key {
        ShiftLeft | ShiftRight | AltLeft | AltRight | ControlLeft | ControlRight | SuperLeft
        | SuperRight | Escape | Enter | NumpadEnter => return None,
        Slash => "/".into(),
        Comma => ",".into(),
        Period => ".".into(),
        BracketLeft => "[".into(),
        BracketRight => "]".into(),
        Backquote => "\x60".into(),
        _ => format!("{key:?}")
            .trim_start_matches("Key")
            .trim_start_matches("Digit")
            .trim_start_matches("Arrow")
            .to_owned(),
    };
    Some(format!(
        "{}{}{}{}",
        if mods.control_key() || mods.super_key() {
            "Ctrl+"
        } else {
            ""
        },
        if mods.alt_key() { "Alt+" } else { "" },
        if mods.shift_key() { "Shift+" } else { "" },
        name
    ))
}

impl VideApp {
    pub(super) fn handle_keyboard(&mut self, key: Key, physical: PhysicalKey, repeat: bool) {
        let s = &mut self.state;
        let focus = self
            .gl_rt
            .as_ref()
            .and_then(|rt| rt.egui_ctx.memory(|m| m.focused()));
        let text = self
            .gl_rt
            .as_ref()
            .is_some_and(|rt| rt.egui_ctx.wants_keyboard_input());
        if key == Key::Named(NamedKey::Escape) {
            if repeat {
                return;
            }
            if s.settings_open {
                if s.player.remapping.take().is_some() {
                    s.player.conflict = None;
                } else if !s.player.settings_search.is_empty() {
                    s.player.settings_search.clear();
                } else if s.settings_category == state::SettingsCategory::Shortcuts
                    && !s.player.shortcuts_search.is_empty()
                {
                    s.player.shortcuts_search.clear();
                } else {
                    s.settings_open = false;
                }
            } else if s.editing_title {
                s.cancel_title_edit()
            } else if s.trim_time_edits.iter().any(Option::is_some) || s.cuts.renaming.is_some() {
            } else if s.delete_confirm_open {
                s.cancel_delete()
            } else if s.save_sheet_open {
                if !s.export_running {
                    s.save_sheet_open = false
                }
            } else if s.active_popover != ActivePopover::None {
                match s.active_popover {
                    ActivePopover::Segments | ActivePopover::Quick if s.trim_mode => {
                        s.menu(ActivePopover::Cuts)
                    }
                    ActivePopover::Queue if s.trim_mode => s.menu(ActivePopover::Cuts),
                    ActivePopover::Folder if !s.player.search.is_empty() => {
                        s.player.search.clear();
                        s.player.folder_cursor = 0;
                    }
                    _ => {
                        s.active_popover = ActivePopover::None;
                    }
                }
            } else if s.player.compact {
                s.player.compact = false
            } else if s.trim_mode {
                s.toggle_trim_mode()
            } else if s.is_fullscreen {
                s.req_toggle_fullscreen = true
            }
            return;
        }
        if s.save_sheet_open || s.sheet_alpha > 0.01 {
            return;
        }
        if s.delete_confirm_open {
            if key == Key::Named(NamedKey::Enter) {
                s.confirm_delete_current()
            }
            return;
        }
        let PhysicalKey::Code(code) = physical else {
            return;
        };
        let Some(chord) = chord(code, self.modifiers) else {
            return;
        };
        if s.settings_open || s.settings_alpha > 0.01 {
            if let Some(target) = s.player.remapping
                && s.settings_open
                && s.settings_category == state::SettingsCategory::Shortcuts
            {
                if repeat {
                    return;
                }
                if matches!(
                    code,
                    KeyCode::MediaPlayPause
                        | KeyCode::MediaTrackPrevious
                        | KeyCode::MediaTrackNext
                        | KeyCode::MediaStop
                ) {
                    s.player.conflict = Some("RESERVED MEDIA KEY".into());
                } else if let Some(&(name, _)) = KEYS
                    .iter()
                    .find(|&&(n, d)| n != target && binding(s, n, d) == chord)
                {
                    s.player.conflict =
                        Some(format!("ALREADY ASSIGNED TO {}", name.to_uppercase()));
                } else {
                    s.settings.preferences.bindings.insert(target.into(), chord);
                    s.player.remapping = None;
                    s.player.conflict = None;
                    s.save_settings();
                }
                return;
            }
            if s.settings_open && chord == "Ctrl+F" && !repeat {
                s.player.focus_settings_search = true;
                return;
            }
            if !text
                && !repeat
                && s.settings_open
                && KEYS
                    .iter()
                    .find(|&&(name, d)| binding(s, name, d) == chord)
                    .is_some_and(|&(name, _)| name == "Settings")
            {
                s.settings_open = false;
            }
            return;
        }
        // The diagnostics overlay owns scrolling, even when the pointer is over the video.
        if s.active_popover == ActivePopover::Info
            && matches!(
                code,
                KeyCode::ArrowDown
                    | KeyCode::ArrowUp
                    | KeyCode::PageDown
                    | KeyCode::PageUp
                    | KeyCode::Home
                    | KeyCode::End
            )
        {
            return;
        }
        // The folder playlist owns Up/Down navigation so they don't adjust volume while browsing.
        if s.active_popover == ActivePopover::Folder
            && matches!(code, KeyCode::ArrowDown | KeyCode::ArrowUp)
        {
            return;
        }
        // Ctrl+Tab can also close the folder when its search field has focus.
        let folder_toggle = s.active_popover == ActivePopover::Folder
            && code == KeyCode::Tab
            && chord.starts_with("Ctrl+");
        if (text && !folder_toggle)
            || s.editing_title
            || s.trim_time_edits.iter().any(Option::is_some)
        {
            return;
        }
        if focus.is_some()
            && (code == KeyCode::Space
                || (code == KeyCode::Tab
                    && !chord.starts_with("Ctrl+")
                    && s.active_popover != ActivePopover::None))
        {
            return;
        }
        let command = match code {
            KeyCode::MediaPlayPause => "Media toggle",
            KeyCode::MediaTrackPrevious => "Previous file",
            KeyCode::MediaTrackNext => "Next file",
            KeyCode::MediaStop => "Stop",
            _ => match KEYS.iter().find(|&&(name, d)| binding(s, name, d) == chord) {
                Some((name, _)) => *name,
                None => return,
            },
        };
        if text && command != "Folder" {
            return;
        }
        if command == "Open file" {
            if !repeat {
                s.open_file_dialog()
            }
            return;
        }
        if command == "Settings" {
            if !repeat {
                s.toggle_settings(None);
            }
            return;
        }
        if command == "Shortcut reference" {
            if !repeat {
                s.toggle_settings(Some(state::SettingsCategory::Shortcuts));
            }
            return;
        }
        if !s.is_video_view_active() {
            return;
        }
        if repeat
            && !matches!(
                command,
                "Back"
                    | "Forward"
                    | "Back further"
                    | "Forward further"
                    | "Volume up"
                    | "Volume down"
                    | "Previous frame"
                    | "Next frame"
                    | "Slower"
                    | "Faster"
            )
        {
            return;
        }
        if s.player.compact
            && !matches!(
                command,
                "Picture in picture"
                    | PLAY
                    | "Media toggle"
                    | "Mute"
                    | "Volume up"
                    | "Volume down"
                    | "Back"
                    | "Forward"
                    | "Next file"
                    | "Previous file"
                    | "Save frame"
                    | "Copy frame"
            )
        {
            s.player.compact = false
        }
        match command {
            PLAY => {
                if s.snapshot.state == PlaybackState::Playing {
                    s.player.held_since = Some(Instant::now());
                    self.space_key = Some(code)
                } else {
                    s.toggle_play_pause()
                }
            }
            "Media toggle" => s.toggle_play_pause(),
            "Stop" => {
                s.send_cmd(PlaybackCommand::Pause);
                s.click_seek_timeline(0.)
            }
            "Back" | "Forward" | "Back further" | "Forward further" => {
                let forward = command.starts_with("Forward");
                if s.trim_mode && s.snapshot.state != PlaybackState::Playing {
                    s.step_frame(if forward {
                        StepDirection::Forward
                    } else {
                        StepDirection::Backward
                    })
                } else {
                    let base = s.settings.skip_interval_secs.max(1);
                    let amount = if command.ends_with("further") {
                        (base * 2).max(30)
                    } else {
                        base
                    };
                    s.send_cmd(PlaybackCommand::SeekRelative {
                        delta_secs: amount as f64 * if forward { 1. } else { -1. },
                        mode: SeekMode::Accurate,
                    });
                }
            }
            "Previous frame" => s.step_frame(StepDirection::Backward),
            "Next frame" => s.step_frame(StepDirection::Forward),
            "Volume up" => s.adjust_volume(5.),
            "Volume down" => s.adjust_volume(-5.),
            "Mute" => {
                let next = !s.snapshot.muted;
                s.send_cmd(PlaybackCommand::SetMute(next));
            }
            "Faster" | "Slower" | "Normal speed" => {
                let next = match command {
                    "Faster" => s.snapshot.rate + 0.1,
                    "Slower" => s.snapshot.rate - 0.1,
                    _ => 1.0,
                }
                .clamp(0.1, 8.);
                s.send_cmd(PlaybackCommand::SetRate(next));
            }
            "Fullscreen" => s.req_toggle_fullscreen = true,
            "Cycle fit" => {
                s.cycle_fit_mode();
            }
            "Subtitles" => {
                s.toggle_subtitles();
            }
            "Loop file" => {
                s.toggle_loop();
            }
            "A–B repeat" if !s.trim_mode => {
                s.set_ab();
            }
            "Undo seek" => {
                if let Some(target) = s.player.seek_origin.take() {
                    s.seek_to(target, SeekMode::Accurate);
                }
            }
            "Save frame" => s.capture(state::FrameDestination::Beside),
            "Copy frame" => s.capture(state::FrameDestination::Clipboard),
            "Copy timestamp" => {
                s.req_copy_diagnostics = Some(media_core::time::format_micros_hms_ms(
                    (s.display_position_secs() * 1e6).round() as i64,
                ));
            }
            "Go to" => {
                s.player.trigger_rect = None;
                s.menu(ActivePopover::Position)
            }
            "Pin window" => {
                s.player.pinned = !s.player.pinned;
            }
            "Picture in picture" => s.toggle_compact(),
            "Folder" => {
                s.player.trigger_rect = None;
                s.menu(ActivePopover::Folder)
            }
            "Next file" => s.navigate_next(),
            "Previous file" => s.navigate_prev(),
            "Previous chapter" => s.chapter(false),
            "Next chapter" => s.chapter(true),
            "Chapters" if !s.snapshot.chapters.is_empty() => {
                s.player.trigger_rect = None;
                s.menu(ActivePopover::Chapters)
            }
            "Media info" => s.menu(ActivePopover::Info),
            "Tracks" => {
                s.player.trigger_rect = None;
                s.menu(ActivePopover::Tracks)
            }
            "Reveal source" => {
                if let Some(path) = &s.snapshot.path {
                    platform::show_in_folder(path)
                }
            }
            // One key for "delete": the file while watching, the segment while trimming.
            "Delete file" if s.trim_mode => s.remove_segment(s.cuts.active),
            "Delete file" => s.request_delete_current(),
            "Trim" => s.toggle_trim_mode(),
            "Set IN" | "Set OUT" if !s.is_audio_only() => {
                if !s.trim_mode {
                    s.toggle_trim_mode()
                }
                if command == "Set IN" {
                    s.set_trim_in_to_current()
                } else {
                    s.set_trim_out_to_current()
                }
            }
            "Jump to IN" => s.jump_mark(false),
            "Jump to OUT" => s.jump_mark(true),
            "Split segment" if s.trim_mode => s.split_segment(),
            "New segment" if s.trim_mode => s.fill_next_gap(),
            "Previous segment" if s.trim_mode => s.step_segment(false),
            "Next segment" if s.trim_mode => s.step_segment(true),
            "Undo trim" => s.undo_trim(false),
            "Redo trim" => s.undo_trim(true),
            "Trim tools" if !s.is_audio_only() => {
                if !s.trim_mode {
                    s.toggle_trim_mode()
                }
                s.player.trigger_rect = None;
                s.menu(ActivePopover::Cuts)
            }
            "Fit selection" if s.trim_mode => s.fit_cut(),
            "Full timeline" => s.cuts.viewport = None,
            "Export clip" => s.open_save_sheet(),
            "Quick export" => s.quick_export(),
            "Queue" => {
                s.player.trigger_rect = None;
                s.menu(ActivePopover::Queue)
            }
            "Window 25%" | "Window 50%" | "Window 100%" | "Window 200%" | "Fit window" => {
                self.pending_window_zoom = Some(match command {
                    "Window 25%" => platform::WindowZoom::Percent(0.25),
                    "Window 50%" => platform::WindowZoom::Percent(0.5),
                    "Window 100%" => platform::WindowZoom::Percent(1.),
                    "Window 200%" => platform::WindowZoom::Percent(2.),
                    _ => platform::WindowZoom::AutoFit,
                })
            }
            _ if command.starts_with("Jump to ") => {
                if let Ok(n) = command[8..].trim_end_matches('%').parse::<f64>() {
                    s.click_seek_timeline(n * 0.01 * s.snapshot.duration_secs)
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_defaults_are_unique_and_hints_follow_remapping() {
        let mut s = AppState::for_ui_test();
        let mut commands = std::collections::HashSet::new();
        let mut chords = std::collections::HashSet::new();
        for &(name, default) in KEYS {
            assert!(commands.insert(name), "{name}");
            assert!(chords.insert(default), "{default}");
        }
        assert_eq!(
            chord(
                KeyCode::KeyE,
                ModifiersState::CONTROL | ModifiersState::SHIFT
            )
            .as_deref(),
            Some("Ctrl+Shift+E")
        );
        assert_eq!(
            chord(KeyCode::BracketLeft, ModifiersState::empty()).as_deref(),
            Some("[")
        );
        assert_eq!(
            chord(KeyCode::Digit7, ModifiersState::empty()).as_deref(),
            Some("7")
        );
        assert!(KEYS.contains(&("Folder", "Ctrl+Tab")));
        assert!(!chords.contains("Tab"));
        assert_eq!(
            chord(KeyCode::Tab, ModifiersState::CONTROL).as_deref(),
            Some("Ctrl+Tab")
        );
        assert_eq!(label_for(&s, "Set IN").as_deref(), Some("I"));
        s.settings
            .preferences
            .bindings
            .insert("Set IN".into(), "K".into());
        assert_eq!(label_for(&s, "Set IN").as_deref(), Some("K"));
        assert_eq!(label_for(&s, "Shortcut reference").as_deref(), Some("?"));

        // Its old name had a middle dot where the brackets are now.
        let bindings = &mut s.settings.preferences.bindings;
        bindings.insert("Play / pause \u{b7} hold for 2×".into(), "J".into());
        rename_bindings(bindings);
        assert_eq!(bindings.len(), 2);
        assert_eq!(label_for(&s, PLAY).as_deref(), Some("J"));
    }
}
