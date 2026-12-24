//! The Matroska block index must equal ffprobe's packet listing exactly: exports seek with
//! these timestamps. Needs `ffmpeg`/`ffprobe` on PATH (skipped otherwise).
//!
//! Extra files (for example OBS recordings) can be checked with
//! `VIDE_MKV_INDEX_FILES=/path/a.mkv:/path/b.webm cargo test -p media-index`
//! (separated by `;` on Windows).

use media_index::{build_frame_index_ffprobe, mkv::index_from_blocks};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// True when the block walk handled the file and matched ffprobe, false when it declined.
fn matches_ffprobe(file: &Path) -> bool {
    let start = Instant::now();
    let Some(fast) = index_from_blocks(file, &AtomicBool::new(false)) else {
        return false;
    };
    let fast_time = start.elapsed();
    let start = Instant::now();
    let slow =
        build_frame_index_ffprobe(Path::new("ffprobe"), file, &AtomicBool::new(false)).unwrap();
    let name = file.display();
    eprintln!(
        "{name}: {} frames, {fast_time:?} against {:?}",
        fast.len(),
        start.elapsed()
    );
    assert_eq!(fast.time_base, slow.time_base, "{name}");
    assert_eq!(fast.start_time, slow.start_time, "{name}");
    assert_eq!(fast.reliable, slow.reliable, "{name}");
    assert_eq!(fast.len(), slow.len(), "{name}");
    for (i, (a, b)) in fast.entries.iter().zip(&slow.entries).enumerate() {
        assert_eq!(
            (a.pts, a.keyframe, a.size),
            (b.pts, b.keyframe, b.size),
            "{name}: frame {i}"
        );
        // FFmpeg 6 and older cut a length off where newer ones round it.
        let ticks = |d: Option<i64>| d.unwrap_or(0);
        assert!(
            (0..=1).contains(&(ticks(a.duration) - ticks(b.duration))),
            "{name}: frame {i} lasts {:?}, not {:?}",
            a.duration,
            b.duration
        );
    }
    // ffprobe also calls it reordering when a decoder merely may reorder.
    assert!(!fast.has_reordering || slow.has_reordering, "{name}");
    true
}

#[test]
fn block_index_equals_ffprobe() {
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("ffmpeg/ffprobe not found; skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("vide-mkvidx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make = |name: &str, rate: &str, args: &str| {
        let out = dir.join(name);
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size=320x240:rate={rate}"))
            .args(["-f", "lavfi", "-i", "sine=frequency=440", "-t", "3"])
            .args(args.split_whitespace())
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success(), "{name}");
        out
    };
    let x264 = "-c:v libx264 -g 30 -c:a aac";
    for (name, rate, args) in [
        ("b.mkv", "30", format!("{x264} -bf 3")),
        ("nob.mkv", "60", format!("{x264} -bf 0")),
        ("film.mkv", "24000/1001", format!("{x264} -bf 3")),
        (
            "hevc.mkv",
            "30",
            "-c:v libx265 -x265-params log-level=error".into(),
        ),
        (
            "vp9.webm",
            "30",
            "-c:v libvpx-vp9 -deadline realtime -c:a libopus".into(),
        ),
        (
            "vp8.webm",
            "30",
            "-c:v libvpx -deadline realtime -c:a libopus".into(),
        ),
        (
            "late.mkv",
            "30",
            format!("{x264} -bf 3 -output_ts_offset 5"),
        ),
        // Clusters of unknown size, as in an interrupted recording.
        ("live.mkv", "30", format!("{x264} -bf 3 -live 1")),
        (
            "small.mkv",
            "30",
            format!("{x264} -bf 3 -cluster_time_limit 100"),
        ),
        (
            "uneven.mkv",
            "30",
            format!("{x264} -bf 3 -vf select='mod(n+2,3)' -fps_mode vfr"),
        ),
    ] {
        assert!(matches_ffprobe(&make(name, rate, &args)), "{name} declined");
    }

    // Declined rather than guessed.
    let whole = std::fs::read(dir.join("b.mkv")).unwrap();
    let cut = dir.join("cut.mkv");
    std::fs::write(&cut, &whole[..whole.len() * 2 / 3]).unwrap();
    assert!(!matches_ffprobe(&cut));
    assert!(!matches_ffprobe(&make("a.mp4", "30", x264)));
    let two = make("two.mkv", "30", "-map 0:v -map 0:v -c:v libx264");
    assert!(!matches_ffprobe(&two));
    // Damaged headers must not crash or hang.
    for i in (0..4096).step_by(29) {
        let mut bad = whole.clone();
        bad[i] ^= 0x55;
        std::fs::write(&cut, &bad).unwrap();
        let _ = index_from_blocks(&cut, &AtomicBool::new(false));
    }
    let _ = std::fs::remove_dir_all(&dir);

    if let Some(files) = std::env::var_os("VIDE_MKV_INDEX_FILES") {
        for file in std::env::split_paths(&files) {
            let handled = matches_ffprobe(&file);
            eprintln!("{}: handled {handled}", file.display());
        }
    }
}
