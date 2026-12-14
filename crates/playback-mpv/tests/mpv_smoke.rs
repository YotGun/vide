use media_core::{PlaybackBackend, PlaybackCommand, PlaybackEvent, TrackKind};
use playback_mpv::MpvBackend;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// libmpv and ffmpeg as vide itself finds them (runtime/, app dir, PATH, system lib dirs).
/// `None` (test skipped) when libmpv isn't installed, unless `VIDE_REQUIRE_LIBMPV=1`, which CI
/// sets wherever it installs mpv so a broken lookup can't pass silently.
fn runtime_tools() -> Option<(PathBuf, PathBuf)> {
    let tools = ffmpeg_worker::discover_tools();
    let Some(mpv) = tools.libmpv else {
        assert!(
            std::env::var_os("VIDE_REQUIRE_LIBMPV").is_none(),
            "libmpv not found in runtime/, PATH or system lib dirs (VIDE_REQUIRE_LIBMPV is set)"
        );
        eprintln!("skipping: libmpv not found in runtime/, PATH or system lib dirs");
        return None;
    };
    let ffmpeg = tools.ffmpeg.expect("ffmpeg not found in runtime/ or PATH");
    Some((mpv, ffmpeg))
}

#[test]
fn mpv_backend_loads_dll_and_receives_property_events() {
    let Some((mpv_dll, ffmpeg)) = runtime_tools() else {
        return;
    };
    assert!(mpv_dll.is_file(), "missing {}", mpv_dll.display());
    assert!(ffmpeg.is_file(), "missing {}", ffmpeg.display());

    let tmp_video = std::env::temp_dir().join(format!("vide_mpv_smoke_{}.mp4", std::process::id()));
    let status = Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=1.5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "ultrafast",
        ])
        .arg(&tmp_video)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());

    let backend =
        MpvBackend::new_with_vo(&mpv_dll, "null").expect("MpvBackend::new_with_vo failed");
    assert!(backend.api_version().starts_with("libmpv API "));

    backend
        .send(PlaybackCommand::Open {
            path: tmp_video.clone(),
            start_paused: true,
            start_secs: None,
        })
        .expect("open command failed");

    // Wait up to 4 seconds for duration and dimensions property-change events
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut got_duration = false;
    let mut got_dims = false;
    while Instant::now() < deadline {
        let snap = backend.snapshot();
        if snap.duration_secs > 1.0 {
            got_duration = true;
        }
        if snap.video_width == 320 && snap.video_height == 180 {
            got_dims = true;
        }
        if got_duration && got_dims {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    drop(backend);
    let _ = std::fs::remove_file(&tmp_video);

    assert!(
        got_duration,
        "did not receive duration property from libmpv"
    );
    assert!(got_dims, "did not receive 320x180 dimensions from libmpv");
}

#[test]
fn album_art_does_not_turn_audio_into_video() {
    let Some((lib, ffmpeg)) = runtime_tools() else {
        return;
    };
    let path = std::env::temp_dir().join(format!("vide_cover_{}.flac", std::process::id()));
    assert!(
        Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=3",
                "-f",
                "lavfi",
                "-i",
                "color=s=64x64:d=0.04",
                "-c:v",
                "png",
                "-disposition:v",
                "attached_pic",
                "-c:a",
                "flac",
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let backend = MpvBackend::new_with_vo(&lib, "null").unwrap();
    backend
        .send(PlaybackCommand::Open {
            path: path.clone(),
            start_paused: false,
            start_secs: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && backend.snapshot().position_secs < 0.3 {
        std::thread::sleep(Duration::from_millis(30));
    }
    let snap = backend.snapshot();
    drop(backend);
    let _ = std::fs::remove_file(path);
    assert!(
        snap.position_secs >= 0.3 && snap.duration_secs > 2.0,
        "{snap:?}"
    );
    assert!(!snap.audio_codec.is_empty());
    assert_eq!((snap.video_width, snap.video_height), (0, 0));
}

#[test]
fn selecting_audio_track_updates_snapshot_on_first_call() {
    let Some((mpv_dll, ffmpeg)) = runtime_tools() else {
        return;
    };
    let tmp_video =
        std::env::temp_dir().join(format!("vide_mpv_audio_tracks_{}.mp4", std::process::id()));
    let status = Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=220:sample_rate=48000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:sample_rate=48000:duration=2",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-map",
            "3:a",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ])
        .arg(&tmp_video)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());

    let backend =
        MpvBackend::new_with_vo(&mpv_dll, "null").expect("MpvBackend::new_with_vo failed");
    let events = backend.subscribe();
    backend
        .send(PlaybackCommand::Open {
            path: tmp_video.clone(),
            start_paused: true,
            start_secs: None,
        })
        .expect("open command failed");

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut audio_ids = Vec::new();
    while Instant::now() < deadline {
        let snap = backend.snapshot();
        audio_ids = snap
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .map(|t| t.id)
            .collect();
        if audio_ids.len() == 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(audio_ids.len(), 3, "expected 3 audio tracks");

    // Drain initial load events before testing single-click track switching.
    while events.try_recv().is_ok() {}

    for &target_id in &[audio_ids[1], audio_ids[2], audio_ids[0]] {
        backend
            .send(PlaybackCommand::SelectAudioTrack(Some(target_id)))
            .expect("select audio track");

        // Immediate snapshot must already reflect the clicked track (no 1-click lag).
        let immediate: Vec<i64> = backend
            .snapshot()
            .tracks
            .into_iter()
            .filter(|t| t.kind == TrackKind::Audio && t.selected)
            .map(|t| t.id)
            .collect();
        assert_eq!(immediate, vec![target_id]);

        // Wait for mpv's `aid` observer to confirm the actual track switch.
        let confirm_deadline = Instant::now() + Duration::from_secs(2);
        let mut confirmed = false;
        while Instant::now() < confirm_deadline {
            if let Ok(PlaybackEvent::TracksChanged(tracks)) =
                events.recv_timeout(Duration::from_millis(50))
            {
                let sel: Vec<i64> = tracks
                    .into_iter()
                    .filter(|t| t.kind == TrackKind::Audio && t.selected)
                    .map(|t| t.id)
                    .collect();
                if sel == vec![target_id] {
                    confirmed = true;
                    break;
                }
            }
        }
        assert!(confirmed, "mpv did not confirm audio track {target_id}");
    }

    drop(backend);
    let _ = std::fs::remove_file(&tmp_video);
}
