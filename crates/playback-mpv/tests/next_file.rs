//! The file opened ahead, and the cores that take turns.
use media_core::{
    PlaybackBackend, PlaybackCommand, PlaybackEvent, PlaybackSnapshot, PlaybackState,
};
use playback_mpv::MpvBackend;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

/// Long enough for a small clip to be open up to its first picture.
const READY: Duration = Duration::from_millis(800);

struct Player {
    backend: Arc<MpvBackend>,
    ffmpeg: PathBuf,
    dir: PathBuf,
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Player {
    /// `None` where libmpv isn't installed, see `mpv_smoke.rs`.
    fn new(test: &str) -> Option<Self> {
        let tools = ffmpeg_worker::discover_tools();
        let Some(library) = tools.libmpv else {
            assert!(
                std::env::var_os("VIDE_REQUIRE_LIBMPV").is_none(),
                "libmpv not found (VIDE_REQUIRE_LIBMPV is set)"
            );
            eprintln!("skipping: libmpv not found");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("vide_next_{test}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let backend = MpvBackend::new_with_vo(&library, "null").unwrap();
        while !backend.has_all_cores() {
            backend.add_core().unwrap();
        }
        Some(Self {
            backend,
            ffmpeg: tools.ffmpeg.expect("ffmpeg not found"),
            dir,
        })
    }

    /// A clip with sound that is this wide.
    fn clip(&self, width: u32) -> PathBuf {
        let path = self.dir.join(format!("{width}.mp4"));
        let picture = format!("testsrc2=s={width}x180:r=30:d=6");
        let done = Command::new(&self.ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", &picture])
            .args(["-f", "lavfi", "-i", "sine=duration=6", "-c:v", "libx264"])
            .args(["-pix_fmt", "yuv420p", "-preset", "ultrafast", "-c:a", "aac"])
            .arg(&path)
            .status();
        assert!(done.unwrap().success());
        path
    }

    fn open(&self, path: &Path, start_secs: Option<f64>) {
        self.backend
            .send(PlaybackCommand::Open {
                path: path.into(),
                start_paused: false,
                start_secs,
            })
            .unwrap();
    }

    /// Wait like the app does, which asks for pictures all the time.
    fn wait(&self, until: impl Fn(&PlaybackSnapshot) -> bool) -> PlaybackSnapshot {
        let start = Instant::now();
        loop {
            self.backend.check_update();
            let now = self.backend.snapshot();
            if until(&now) {
                return now;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{now:?}");
            sleep(Duration::from_millis(10));
        }
    }

    fn wait_for(&self, width: u32) {
        self.wait(|s| {
            s.video_width == width && s.state == PlaybackState::Playing && s.position_secs > 0.1
        });
        self.backend.close_last();
    }

    fn events(&self) -> Vec<PlaybackEvent> {
        self.backend.subscribe().try_iter().collect()
    }
}

#[test]
fn a_file_opened_ahead_goes_on_at_once_with_the_same_settings() {
    let Some(player) = Player::new("settings") else {
        return;
    };
    let (a, b) = (player.clip(320), player.clip(400));
    player.open(&a, None);
    player.wait_for(320);
    for setting in [
        PlaybackCommand::SetVolume(37.0),
        PlaybackCommand::SetRate(1.5),
    ] {
        player.backend.send(setting).unwrap();
    }
    player.backend.prepare(&b, None).unwrap();
    // This one comes while the file is on its way.
    player.backend.send(PlaybackCommand::SetMute(true)).unwrap();
    sleep(READY);
    assert!(player.backend.has_prepared());
    let now = player.backend.snapshot();
    assert_eq!((now.path.as_ref(), now.video_width), (Some(&a), 320));
    let of_b = |e: &PlaybackEvent| matches!(e, PlaybackEvent::VideoDimensions { width: 400, .. });
    assert!(!player.events().iter().any(of_b));

    let core = player.backend.playing_core();
    player.open(&b, None);
    let now = player.backend.snapshot();
    assert_ne!(player.backend.playing_core(), core);
    assert!(!player.backend.has_prepared() && player.backend.has_picture());
    assert_eq!(now.path.as_ref(), Some(&b));
    assert_eq!(now.title, "400.mp4");
    assert_eq!((now.state, now.video_width), (PlaybackState::Playing, 400));

    player.backend.close_last();
    let now = player.wait(|s| s.position_secs > 0.6);
    assert_eq!((now.volume, now.rate, now.muted), (37.0, 1.5, true));
    let events = player.events();
    let PlaybackEvent::Opened { path, .. } = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!(path, &b);
    // The first file has been let go of. The app hears nothing of that.
    let of_a = |e: &PlaybackEvent| {
        matches!(
            e,
            PlaybackEvent::EndOfStream
                | PlaybackEvent::Error(_)
                | PlaybackEvent::VideoDimensions { width: 320, .. }
        )
    };
    assert!(!events.iter().any(of_a), "{events:?}");
}

#[test]
fn files_not_opened_ahead_take_turns_in_the_cores() {
    let Some(player) = Player::new("turns") else {
        return;
    };
    let clips = [320, 400, 480].map(|width| (width, player.clip(width)));
    let order = [0, 1, 2, 0, 1];
    let mut core = player.backend.playing_core();
    for (n, (width, path)) in order.map(|i| &clips[i]).into_iter().enumerate() {
        player.open(path, None);
        assert_eq!(player.backend.snapshot().video_width, 0);
        player.wait_for(*width);
        assert_ne!(player.backend.playing_core(), core, "file {n}");
        core = player.backend.playing_core();
        assert_eq!(player.backend.files_opened(), n as u64 + 1);
    }
    // Before the one before is there, the last one counts.
    player.open(&clips[2].1, None);
    player.open(&clips[0].1, None);
    player.open(&clips[1].1, None);
    player.wait_for(400);
}

#[test]
fn a_file_nobody_expects_leaves_the_one_opened_ahead_alone() {
    let Some(player) = Player::new("unexpected") else {
        return;
    };
    let [a, b, c] = [320, 400, 480].map(|width| player.clip(width));
    player.open(&a, None);
    player.wait_for(320);
    player.backend.prepare(&b, None).unwrap();
    assert!(!player.backend.is_prepared());
    sleep(READY);
    assert!(player.backend.is_prepared());

    player.open(&c, None);
    player.wait_for(480);
    assert!(player.backend.is_prepared());
    // The first file is let go of meanwhile, so this one has a free core as well.
    sleep(READY);
    player.open(&a, None);
    player.wait_for(320);
    player.open(&b, None);
    assert_eq!(player.backend.snapshot().video_width, 400);
    player.wait_for(400);
}

#[test]
fn another_start_or_another_content_opens_the_file_anew() {
    let Some(player) = Player::new("anew") else {
        return;
    };
    let (a, b, c) = (player.clip(320), player.clip(400), player.clip(480));
    player.open(&a, None);
    player.wait_for(320);

    player.backend.prepare(&b, Some(3.0)).unwrap();
    sleep(READY);
    player.open(&b, Some(3.0));
    let now = player.backend.snapshot();
    assert_eq!(now.video_width, 400);
    assert!(now.position_secs > 2.9, "{now:?}");
    player.wait(|s| s.position_secs > 3.3);

    player.backend.prepare(&a, None).unwrap();
    sleep(READY);
    player.open(&a, Some(2.0));
    assert_eq!(player.backend.snapshot().video_width, 0);
    player.wait_for(320);
    assert!(player.backend.position_secs_fast() > 1.9);

    player.backend.prepare(&b, None).unwrap();
    sleep(READY);
    std::fs::copy(&c, &b).unwrap();
    player.open(&b, None);
    player.wait_for(480);

    player.backend.prepare(&a, None).unwrap();
    player.backend.unprepare();
    assert!(!player.backend.has_prepared());
    player.open(&a, None);
    player.wait_for(320);
}

#[test]
fn a_broken_file_opened_ahead_fails_when_it_is_its_turn() {
    let Some(player) = Player::new("broken") else {
        return;
    };
    let (a, broken) = (player.clip(320), player.dir.join("broken.mp4"));
    std::fs::write(&broken, b"nothing to see").unwrap();
    player.open(&a, None);
    player.wait_for(320);
    player.events();

    player.backend.prepare(&broken, None).unwrap();
    sleep(READY);
    let error = |e: &PlaybackEvent| matches!(e, PlaybackEvent::Error(_));
    assert!(!player.events().iter().any(error));
    assert_eq!(player.backend.snapshot().state, PlaybackState::Playing);

    player.open(&broken, None);
    player.wait(|s| matches!(s.state, PlaybackState::Failed(_)));
    assert!(player.events().iter().any(error));
    assert!(
        player
            .backend
            .prepare(&player.dir.join("gone.mp4"), None)
            .is_err()
    );

    player.open(&a, None);
    player.wait_for(320);
}
