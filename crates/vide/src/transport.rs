//! Publish changes to the platform media session. The OS runs its own clock.
use super::*;
use raw_window_handle::HasWindowHandle;
use souvlaki::{
    MediaControlEvent as Event, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
    PlatformConfig, SeekDirection,
};

#[derive(Default)]
pub struct Session {
    controls: Option<MediaControls>,
    attempted: bool,
    title: String,
    duration: f64,
    playing: Option<bool>,
    last_position: f64,
}

impl Session {
    pub fn sync(&mut self, s: &AppState, w: &Window, proxy: &EventLoopProxy<UserEvent>) {
        if !s.is_video_view_active() {
            if self.attempted {
                *self = Self::default()
            }
            return;
        }
        if !self.attempted {
            self.attempted = true;
            let hwnd = match w.window_handle().map(|h| h.as_raw()) {
                Ok(raw_window_handle::RawWindowHandle::Win32(h)) => {
                    Some(h.hwnd.get() as *mut std::ffi::c_void)
                }
                _ => None,
            };
            if cfg!(windows) && hwnd.is_none() {
                return;
            }
            let config = PlatformConfig {
                display_name: "vide",
                dbus_name: "vide",
                hwnd,
            };
            let proxy = proxy.clone();
            match MediaControls::new(config).and_then(|mut c| {
                c.attach(move |e| {
                    let _ = proxy.send_event(UserEvent::Media(e));
                })?;
                Ok(c)
            }) {
                Ok(c) => self.controls = Some(c),
                Err(e) => tracing::warn!("Media session unavailable: {e:?}"),
            }
        }
        let Some(controls) = &mut self.controls else {
            return;
        };
        let snap = &s.snapshot;
        if self.title != snap.title || self.duration != snap.duration_secs {
            self.title.clone_from(&snap.title);
            self.duration = snap.duration_secs;
            let _ = controls.set_metadata(MediaMetadata {
                title: Some(&self.title),
                duration: Duration::try_from_secs_f64(self.duration).ok(),
                ..Default::default()
            });
            self.playing = None;
        }
        let playing = snap.state == PlaybackState::Playing;
        if self.playing != Some(playing)
            || (snap.position_secs - self.last_position).abs() > 5.
            || (!playing && self.last_position != snap.position_secs)
        {
            let progress = Duration::try_from_secs_f64(snap.position_secs)
                .ok()
                .map(MediaPosition);
            let _ = controls.set_playback(if playing {
                MediaPlayback::Playing { progress }
            } else {
                MediaPlayback::Paused { progress }
            });
            self.playing = Some(playing);
            self.last_position = snap.position_secs;
        }
    }

    pub fn handle(&mut self, event: Event, s: &mut AppState, window: &Window) {
        let relative = |s: &mut AppState, direction, secs| {
            s.send_cmd(PlaybackCommand::SeekRelative {
                mode: SeekMode::Accurate,
                delta_secs: if direction == SeekDirection::Forward {
                    secs
                } else {
                    -secs
                },
            })
        };
        match event {
            Event::Play if s.snapshot.state != PlaybackState::Playing => s.toggle_play_pause(),
            Event::Pause => s.send_cmd(PlaybackCommand::Pause),
            Event::Toggle => s.toggle_play_pause(),
            Event::Next => s.navigate_next(),
            Event::Previous => s.navigate_prev(),
            Event::Stop => {
                s.send_cmd(PlaybackCommand::Pause);
                s.click_seek_timeline(0.)
            }
            Event::Seek(d) => relative(s, d, s.settings.skip_interval_secs as f64),
            Event::SeekBy(d, t) => relative(s, d, t.as_secs_f64()),
            Event::SetPosition(p) => s.click_seek_timeline(p.0.as_secs_f64()),
            Event::SetVolume(v) if v.is_finite() => {
                s.set_volume_percent(v.clamp(0., 1.) * 100.);
                #[cfg(all(unix, not(target_os = "macos")))]
                if let Some(c) = &mut self.controls {
                    let _ = c.set_volume(s.volume_percent() / 100.);
                }
            }
            Event::Raise => platform::bring_to_foreground(window),
            Event::Quit => s.req_close = true,
            _ => {}
        }
        window.request_redraw();
    }
}
