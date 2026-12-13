use media_core::{PlaybackBackend, PlaybackCommand};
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
