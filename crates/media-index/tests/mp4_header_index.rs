//! The MP4/MOV header index must equal ffprobe's packet listing exactly: exports seek with
//! these timestamps. Needs `ffmpeg`/`ffprobe` on PATH (skipped otherwise).
//!
//! Extra files (for example phone recordings) can be checked with
//! `VIDE_MP4_INDEX_FILES=/path/a.mov:/path/b.mp4 cargo test -p media-index`.

use media_index::{
    build_frame_index_ffprobe,
    mp4::{display_size, frame_bytes, index_from_header},
};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn ffmpeg(args: &[&str]) {
    let st = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args)
        .status()
        .unwrap();
    assert!(st.success(), "ffmpeg {args:?}");
}

/// `Ok(true)` when the header path handled the file and matched ffprobe, `Ok(false)` when it
/// declined (fallback), `Err` on any difference.
fn compare(file: &Path) -> Result<bool, String> {
    let Some(fast) = index_from_header(file) else {
        return Ok(false);
    };
    let slow = build_frame_index_ffprobe(Path::new("ffprobe"), file, &AtomicBool::new(false))
        .map_err(|e| e.to_string())?;
    let name = file.display();
    if fast.time_base.num * slow.time_base.den != slow.time_base.num * fast.time_base.den {
        return Err(format!(
            "{name}: time base {:?} vs {:?}",
            fast.time_base, slow.time_base
        ));
    }
    if fast.entries.len() != slow.entries.len() {
        return Err(format!(
            "{name}: {} vs {} frames",
            fast.entries.len(),
            slow.entries.len()
        ));
    }
    if let Some(i) = (0..fast.entries.len()).find(|&i| fast.entries[i] != slow.entries[i]) {
        return Err(format!(
            "{name}: frame {i}: {:?} vs {:?}",
            fast.entries[i], slow.entries[i]
        ));
    }
    if (fast.has_reordering, fast.reliable) != (slow.has_reordering, slow.reliable) {
        return Err(format!("{name}: reordering/reliable differ"));
    }
    if fast.start_time != slow.start_time {
        return Err(format!(
            "{name}: start {:?} vs {:?}",
            fast.start_time, slow.start_time
        ));
    }
    // Packets found through the header hold the same bytes as the ones FFmpeg reads.
    let sums = packet_sums(file);
    for e in fast.entries.iter().step_by(7) {
        let ours = frame_bytes(file, e.pts).map(|b| adler32(&b));
        if ours.is_none() || ours != sums.get(&e.pts).copied() {
            return Err(format!("{name}: bytes of the frame at {} differ", e.pts));
        }
    }
    Ok(true)
}

/// FFmpeg's Adler-32, which starts from 0.
fn adler32(bytes: &[u8]) -> u32 {
    let (a, b) = bytes.iter().fold((0u32, 0u32), |(a, b), &x| {
        let a = (a + u32::from(x)) % 65521;
        (a, (b + a) % 65521)
    });
    b << 16 | a
}

/// Checksum of every video packet by timestamp.
fn packet_sums(file: &Path) -> std::collections::HashMap<i64, u32> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-copyts", "-i"])
        .arg(file)
        .args(["-map", "0:v:0", "-c", "copy", "-copytb", "1"])
        .args(["-avoid_negative_ts", "disabled", "-f", "framecrc", "-"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let cols: Vec<&str> = l.split(',').map(str::trim).collect();
            let sum = u32::from_str_radix(cols.get(5)?.trim_start_matches("0x"), 16).ok()?;
            Some((cols.get(2)?.parse().ok()?, sum))
        })
        .collect()
}

#[test]
fn header_index_equals_ffprobe() {
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("ffmpeg/ffprobe not found; skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("vide-mp4idx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let src = [
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=30",
        "-t",
        "3",
    ];
    let enc = |extra: &[&str], out: &str| {
        let mut a: Vec<&str> = src.to_vec();
        a.extend_from_slice(extra);
        let o = p(out);
        a.push(&o);
        ffmpeg(&a);
    };
    enc(&["-c:v", "libx264", "-bf", "3", "-g", "30"], "b.mp4");
    enc(&["-c:v", "libx264", "-bf", "0"], "nob.mp4");
    // Like the AMD encoders write it: every frame is decoded two frames early, in order.
    let early = ["-c:v", "libx264", "-bf", "0", "-bsf:v", "setts=dts=DTS-2"];
    enc(&early, "early.mp4");
    enc(&["-c:v", "libx264", "-bf", "3", "-f", "mov"], "b.mov");
    enc(
        &[
            "-c:v",
            "libx264",
            "-bf",
            "3",
            "-movflags",
            "negative_cts_offsets",
        ],
        "neg.mp4",
    );
    enc(
        &["-c:v", "libx264", "-bf", "3", "-use_editlist", "0"],
        "noedit.mp4",
    );
    enc(
        &[
            "-c:v",
            "libx264",
            "-bf",
            "3",
            "-movflags",
            "+frag_keyframe+empty_moov",
        ],
        "frag.mp4",
    );
    if Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("libx265"))
    {
        enc(
            &["-c:v", "libx265", "-x265-params", "log-level=none"],
            "h.mp4",
        );
    }
    // Edits that start mid-GOP and between frames (stream copies from a seek).
    ffmpeg(&["-ss", "0.5", "-i", &p("b.mp4"), "-c", "copy", &p("cut.mp4")]);
    ffmpeg(&[
        "-ss",
        "1.37",
        "-i",
        &p("b.mov"),
        "-c",
        "copy",
        &p("cut.mov"),
    ]);
    // Variable frame rate.
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=30",
        "-t",
        "3",
        "-vf",
        "setpts='PTS+if(gt(N,20),0.02/TB,0)+if(gt(N,50),0.013/TB,0)'",
        "-fps_mode",
        "vfr",
        "-c:v",
        "libx264",
        "-bf",
        "2",
        &p("vfr.mp4"),
    ]);

    // Sound that starts before the picture: an empty edit holds the video back.
    let sound = ["-f", "lavfi", "-i", "sine=duration=3", "-itsoffset", "0.37"];
    for (video, out) in [("b.mp4", "late.mp4"), ("nob.mp4", "late.mov")] {
        let (video, out) = (p(video), p(out));
        let map = ["-map", "1:v", "-map", "0:a", "-c:v", "copy", "-c:a", "aac"];
        ffmpeg(&[&sound[..], &["-i", &video], &map, &[&out]].concat());
    }

    // Pixels that aren't square, and a picture that is shown on its side.
    enc(&["-c:v", "libx264", "-aspect", "16:9"], "wide.mp4");
    let (upright, turned) = (p("b.mp4"), p("turned.mp4"));
    let turn = ["-display_rotation", "90", "-i", &upright, "-c", "copy"];
    ffmpeg(&[&turn[..], &[&turned]].concat());
    for (f, size) in [
        ("b.mov", (320, 240)),
        ("wide.mp4", (427, 240)),
        ("turned.mp4", (240, 320)),
    ] {
        assert_eq!(display_size(&dir.join(f)), Some(size), "{f}");
    }

    let mut handled = 0;
    let mut errors = Vec::new();
    for f in [
        "b.mp4",
        "nob.mp4",
        "b.mov",
        "neg.mp4",
        "noedit.mp4",
        "h.mp4",
        "cut.mp4",
        "cut.mov",
        "vfr.mp4",
        "late.mp4",
        "late.mov",
    ] {
        let path = dir.join(f);
        if !path.exists() {
            continue;
        }
        match compare(&path) {
            Ok(true) => handled += 1,
            Ok(false) => errors.push(format!("{f}: header reader declined a plain file")),
            Err(e) => errors.push(e),
        }
    }
    // Fragmented files go to ffprobe.
    assert!(index_from_header(&dir.join("frag.mp4")).is_none());
    // Not an MP4 at all.
    std::fs::write(dir.join("x.mp4"), b"\x47\x40\x00\x10 not mp4").unwrap();
    assert!(index_from_header(&dir.join("x.mp4")).is_none());

    if let Ok(list) = std::env::var("VIDE_MP4_INDEX_FILES") {
        for f in std::env::split_paths(&list) {
            match compare(&f) {
                Ok(true) => handled += 1,
                Ok(false) => {
                    eprintln!("{}: header reader declined (ffprobe fallback)", f.display())
                }
                Err(e) => errors.push(e),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(errors.is_empty(), "{errors:#?}");
    assert!(handled >= 10, "only {handled} files handled");
}
