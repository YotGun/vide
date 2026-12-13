use media_core::{PlaybackBackend, PlaybackCommand, SeekMode};
use playback_mpv::MpvBackend;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// libmpv and ffmpeg as vide itself finds them (runtime/, app dir, PATH, system lib dirs).
fn runtime_tools() -> (PathBuf, PathBuf) {
    let tools = ffmpeg_worker::discover_tools();
    let mpv = tools
        .libmpv
        .expect("libmpv not found in runtime/, PATH or system lib dirs");
    let ffmpeg = tools.ffmpeg.expect("ffmpeg not found in runtime/ or PATH");
    (mpv, ffmpeg)
}

#[test]
#[ignore]
fn benchmark_mpv_scrubbing_modes() {
    let (mpv_dll, ffmpeg) = runtime_tools();
    let tmp_video = std::env::temp_dir().join("vide_scrub_bench_1080p60.mp4");

    if !tmp_video.exists() {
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
                "testsrc2=size=1920x1080:rate=60:duration=12",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "180",
                "-keyint_min",
                "180",
                "-sc_threshold",
                "0",
                "-preset",
                "ultrafast",
                "-crf",
                "22",
            ])
            .arg(&tmp_video)
            .status()
            .unwrap();
        assert!(status.success());
    }

    for (label, hwdec, mode) in [
        ("auto-copy + exact", "auto-copy", SeekMode::Accurate),
        ("auto-copy + keyframe", "auto-copy", SeekMode::Keyframe),
        ("sw (no)   + exact", "no", SeekMode::Accurate),
        ("sw (no)   + keyframe", "no", SeekMode::Keyframe),
    ] {
        let backend = MpvBackend::new_with_vo(&mpv_dll, "null").unwrap();
        backend
            .send(PlaybackCommand::SetHardwareDecode(hwdec != "no"))
            .unwrap();
        backend
            .send(PlaybackCommand::Open {
                path: tmp_video.clone(),
                start_paused: true,
                start_secs: None,
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(400));

        let targets = [1.5, 4.7, 8.2, 2.9, 10.4, 5.1, 7.8, 1.1, 9.6, 3.3];
        let mut total = Duration::ZERO;
        for &t in &targets {
            let t0 = Instant::now();
            backend
                .send(PlaybackCommand::Seek {
                    target_secs: t,
                    mode,
                })
                .unwrap();
            // Wait until snapshot position moves near target or timeout 1s
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                let p = backend.snapshot().position_secs;
                if (p - t).abs() < if mode == SeekMode::Keyframe { 3.1 } else { 0.1 }
                    && t0.elapsed() > Duration::from_millis(1)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            total += t0.elapsed();
        }
        println!(
            "[BENCH] {:<22}: avg {:.1} ms / seek (total {:.0} ms for 10 seeks)",
            label,
            total.as_secs_f64() * 1000.0 / targets.len() as f64,
            total.as_secs_f64() * 1000.0
        );
        drop(backend);
    }
    let _ = std::fs::remove_file(&tmp_video);
}
