use media_core::{PlaybackBackend, PlaybackCommand, PlaybackEvent, TrackKind};
use playback_mpv::MpvBackend;
use std::path::{Path, PathBuf};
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

    let subtitles = tmp_video.with_extension("srt");
    std::fs::write(&subtitles, "1\n00:00:00,000 --> 00:00:01,500\nSample\n").unwrap();
    for cmd in [
        PlaybackCommand::SetSubtitles {
            languages: "en,fr".into(),
            size: 55,
            position: 80,
            outline: 3,
            background: true,
        },
        PlaybackCommand::AddExternalSubtitle(subtitles.clone()),
        PlaybackCommand::SetAudioDelay(0.25),
        PlaybackCommand::SetSubtitleDelay(-0.5),
        PlaybackCommand::SetRate(2.0),
        PlaybackCommand::SetRotation(90),
        PlaybackCommand::SetRotation(0),
        PlaybackCommand::SetRepeat(Some((0.25, 1.25))),
        PlaybackCommand::SetRepeat(None),
        PlaybackCommand::SetBoost(true),
        PlaybackCommand::SetVolume(180.),
    ] {
        backend.send(cmd).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while !backend
        .snapshot()
        .tracks
        .iter()
        .any(|t| t.kind == TrackKind::Subtitle && t.selected)
    {
        assert!(
            Instant::now() < deadline,
            "external subtitle was not selected"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let snap = backend.snapshot();
    assert_eq!(snap.volume, 180.);
    assert_eq!(snap.rate, 2.);
    assert_eq!(snap.audio_delay, 0.25);
    assert_eq!(snap.subtitle_delay, -0.5);
    backend.send(PlaybackCommand::SetBoost(false)).unwrap();
    drop(backend);
    let _ = std::fs::remove_file(subtitles);
    let _ = std::fs::remove_file(&tmp_video);
}

#[test]
fn preview_seeks_to_keyframe_then_exact_picture() {
    let Some((mpv, ffmpeg)) = runtime_tools() else {
        return;
    };
    let path = std::env::temp_dir().join(format!("vide-preview-render-{}.mp4", std::process::id()));
    let ok = Command::new(ffmpeg)
        .args([
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            concat!(
                "color=red:s=320x180:r=30:d=1[red];",
                "color=blue:s=320x180:r=30:d=1[blue];",
                "[red][blue]concat=n=2:v=1:a=0"
            ),
            "-c:v",
            "libx264",
            "-g",
            "60",
            "-sc_threshold",
            "0",
        ])
        .arg(&path)
        .status()
        .unwrap();
    assert!(ok.success());
    let start = Instant::now();
    let decoder = playback_mpv::PreviewDecoder::open(&mpv, &path, true).unwrap();
    eprintln!("open {:?}", start.elapsed());
    // A superseded exact seek may still be decoding. Its restart must not
    // complete the next keyframe seek or report the superseded image.
    for target in [0.3, 1.6, 0.4, 1.2] {
        assert!(
            decoder
                .seek_while(target, true, || false)
                .unwrap()
                .is_none()
        );
    }
    for (target, exact, expected) in [
        (1.6, false, 0.),
        (1.6, true, 1.6),
        (0.3, true, 0.3),
        (1.2, true, 1.2),
    ] {
        let t = Instant::now();
        let img = decoder.seek(target, exact).unwrap();
        let middle = (img.size[1] / 2 * img.size[0] + img.size[0] / 2) * 3;
        let px = &img.rgb[middle..middle + 3];
        eprintln!(
            "seek {target} exact {exact} pts {} pixel {px:?} {:?}",
            img.position,
            t.elapsed()
        );
        assert!((img.position - expected).abs() < 0.001);
        assert!(if expected < 1. {
            px[0] > 200 && px[2] < 50
        } else {
            px[0] < 50 && px[2] > 200
        });
    }
    drop(decoder);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn preview_plays_on_with_every_frame_at_its_own_position() {
    let Some((mpv, ffmpeg)) = runtime_tools() else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("vide-strip-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let run = |args: &[&str], out: &Path| {
        let ok = Command::new(&ffmpeg)
            .args(["-nostdin", "-y", "-v", "error"])
            .args(args)
            .arg(out)
            .status()
            .unwrap();
        assert!(ok.success());
    };
    let wide = dir.join("wide.mp4");
    let source = "testsrc2=s=640x360:r=30:d=3";
    let encode = ["-c:v", "libx264", "-g", "45", "-bf", "3"];
    run(
        &[&["-f", "lavfi", "-i", source][..], &encode].concat(),
        &wide,
    );
    let turned = dir.join("turned.mp4");
    run(
        &[
            "-display_rotation",
            "90",
            "-i",
            wide.to_str().unwrap(),
            "-c",
            "copy",
        ],
        &turned,
    );
    // Every third frame is missing, so the frames are not evenly spaced.
    let uneven = dir.join("uneven.mp4");
    let drop = ["-vf", "select='mod(n+2,3)'", "-fps_mode", "vfr"];
    run(
        &[&["-f", "lavfi", "-i", source][..], &drop, &encode].concat(),
        &uneven,
    );
    let even: Vec<f64> = (0..90).map(|n| n as f64 / 30.).collect();
    let gaps: Vec<f64> = (0..90)
        .filter(|n| n % 3 != 1)
        .map(|n| n as f64 / 30.)
        .collect();
    for (path, times) in [(&wide, &even), (&turned, &even), (&uneven, &gaps)] {
        for hardware in [false, true] {
            let decoder = playback_mpv::PreviewDecoder::open(&mpv, path, hardware).unwrap();
            for (from, limit) in [(0, 20), (17, 30), (50, 1), (times.len() - 12, 100)] {
                decoder.seek(times[from], true).unwrap();
                let mut strip = Vec::new();
                let taken = decoder
                    .play(
                        limit,
                        |n| times.get(from + 1 + n).copied(),
                        |n, image| {
                            assert_eq!(n, strip.len());
                            strip.push(image);
                            true
                        },
                    )
                    .unwrap();
                assert_eq!(taken, strip.len());
                assert!(taken >= limit.min(times.len() - from - 1));
                for image in strip.iter().step_by(4).chain(strip.last()) {
                    let exact = decoder.seek(image.position, true).unwrap();
                    assert!(
                        exact.rgb == image.rgb,
                        "{path:?} hardware {hardware} from {from} at {}",
                        image.position
                    );
                }
            }
            // Positions that don't fit what was decoded must not go unnoticed.
            decoder.seek(0., true).unwrap();
            assert!(
                decoder
                    .play(10, |n| times.get(n + 2).copied(), |_, _| true)
                    .is_err()
            );
        }
    }
    // Turned the way FFmpeg turns it, and in no other way.
    for degrees in ["90", "180", "270"] {
        let path = dir.join(format!("turned{degrees}.mp4"));
        let source = wide.to_str().unwrap();
        run(
            &["-display_rotation", degrees, "-i", source, "-c", "copy"],
            &path,
        );
        let image = playback_mpv::PreviewDecoder::open(&mpv, &path, false)
            .unwrap()
            .seek(1., true)
            .unwrap();
        let off = |flip: &str| {
            let fit = "scale=168:96:force_original_aspect_ratio=decrease:flags=area";
            let raw = Command::new(&ffmpeg)
                .args(["-nostdin", "-v", "error", "-ss", "1", "-i"])
                .arg(&path)
                .args(["-frames:v", "1", "-vf"])
                .arg(format!("{flip}{fit},pad=168:96:-1:-1"))
                .args(["-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"])
                .output()
                .unwrap()
                .stdout;
            assert_eq!(raw.len(), image.rgb.len());
            let sum: u64 = raw
                .iter()
                .zip(&image.rgb)
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
            sum as f64 / raw.len() as f64
        };
        let (right, wrong) = (off(""), off("hflip,vflip,"));
        assert!(
            right < 10. && wrong > right * 3.,
            "{degrees}: {right:.1} off, {wrong:.1} upside down"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
