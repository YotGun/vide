//! Clips cut by copying packets must decode to exactly the source's pictures and sound, at the
//! source's times. Needs `ffmpeg` on PATH (skipped otherwise).
//!
//! `VIDE_CUT_BENCH=<video> cargo test -p media-index --release --test mp4_cut -- --ignored --nocapture`
//! times cuts of a real file.
use media_core::FrameIndex;
use media_index::mp4::index_from_header;
use media_index::mp4_cut::{Audio, Cut, CutError, Part, Plan, clean_end, encoder_hints};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const RATE: f64 = 48_000.0;

struct Env {
    dir: PathBuf,
    encoders: String,
    /// FFmpeg 6.1 shows what an edit list hides when dav1d decodes AV1.
    libaom: bool,
}

/// A video with everything it shows and plays.
struct Source {
    path: PathBuf,
    index: FrameIndex,
    pictures: Vec<String>,
    sounds: Vec<Vec<f32>>,
}

impl Env {
    fn new(name: &str) -> Option<Self> {
        let list = |what| {
            let out = Command::new("ffmpeg").args(["-hide_banner", what]).output();
            Some(String::from_utf8_lossy(&out.ok()?.stdout).into_owned())
        };
        let (Some(encoders), Some(decoders)) = (list("-encoders"), list("-decoders")) else {
            eprintln!("ffmpeg not found; skipped");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("vide-cut-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(Self {
            dir,
            encoders,
            libaom: decoders.contains("libaom-av1"),
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn run(&self, args: &[&str]) -> Vec<u8> {
        let out = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-y"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "ffmpeg {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn open(&self, path: PathBuf) -> Source {
        Source {
            index: index_from_header(&path).expect("plain MP4"),
            pictures: self.pictures(&path),
            sounds: self.sounds(&path),
            path,
        }
    }

    /// Four seconds at 30 fps, a keyframe every 30 frames, and a sound that differs everywhere.
    fn source(&self, name: &str, args: &[&str]) -> PathBuf {
        let out = self.path(name);
        let mut all = vec!["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:d=4"];
        all.extend(["-f", "lavfi", "-i"]);
        all.push("aevalsrc=0.3*sin(2*PI*(300+200*t)*t)|0.3*sin(2*PI*(900-90*t)*t):s=48000:d=4");
        all.extend(args);
        let file = out.to_str().unwrap().to_owned();
        all.push(&file);
        self.run(&all);
        out
    }

    /// Checksum of every picture, in the order shown.
    fn pictures(&self, file: &Path) -> Vec<String> {
        let file = file.to_str().unwrap();
        let decoder: &[&str] = match self.libaom && file.contains("av1") {
            true => &["-c:v", "libaom-av1"],
            false => &[],
        };
        let args = ["-i", file, "-map", "0:v:0"];
        let format = ["-fps_mode", "passthrough", "-f", "framemd5", "-"];
        String::from_utf8(self.run(&[decoder, &args, &format].concat()))
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.rsplit(',').next().unwrap().trim().to_owned())
            .collect()
    }

    /// Every audio track as a player with the picture hears it: silence where it has nothing yet.
    fn sounds(&self, file: &Path) -> Vec<Vec<f32>> {
        let file = file.to_str().unwrap();
        let info = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-i", file])
            .output()
            .unwrap();
        let info = String::from_utf8_lossy(&info.stderr).into_owned();
        (0..info.matches(": Audio: ").count())
            .map(|track| {
                let map = format!("0:a:{track}");
                let filter = "aresample=async=1:first_pts=0";
                let args = ["-i", file, "-map", &map, "-af", filter, "-ac", "1"];
                self.run(&[&args[..], &["-f", "f32le", "-"]].concat())
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect()
            })
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // VIDE_KEEP_TEST_FILES=1 keeps the fixtures for inspection.
        if std::env::var_os("VIDE_KEEP_TEST_FILES").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn copy(frames: Range<usize>) -> Part {
    Part {
        frames,
        encoded: None,
    }
}

fn cut(
    source: &Path,
    index: &FrameIndex,
    parts: &[Part],
    shown: Range<usize>,
    out: &Path,
) -> Result<usize, CutError> {
    let cancel = AtomicBool::new(false);
    let plan = Plan::new(&Cut {
        source,
        index,
        parts,
        shown,
        audio: Audio::Source,
    })?;
    let _ = std::fs::remove_file(out);
    plan.write(out, &cancel, &|_| {})?;
    assert_eq!(std::fs::metadata(out).unwrap().len(), plan.size());
    plan.check(out, &cancel)
}

/// The clip has exactly the frames `shown` of the source at their times, with the sound of the
/// same moment on every track.
fn check(env: &Env, source: &Source, shown: Range<usize>, out: &Path, what: &str) {
    let index = &source.index;
    let clip = env.open(out.to_owned());
    assert_eq!(
        clip.pictures,
        source.pictures[shown.clone()],
        "{what}: pictures"
    );
    let first = index.entries[shown.start].pts;
    let wanted: Vec<i64> = index.entries[shown.clone()]
        .iter()
        .map(|e| e.pts - first)
        .collect();
    let times: Vec<i64> = clip.index.entries.iter().map(|e| e.pts).collect();
    assert_eq!(times, wanted, "{what}: times");

    let samples = |ticks: i64| (ticks as f64 * index.time_base.as_f64() * RATE).round() as usize;
    let from = samples(first - index.entries[0].pts);
    let length = samples(index.exclusive_end(shown.end - 1).unwrap().pts - first);
    assert_eq!(clip.sounds.len(), source.sounds.len(), "{what}: tracks");
    for (track, (got, all)) in clip.sounds.iter().zip(&source.sounds).enumerate() {
        let kept = &all[from..(from + length).min(all.len())];
        // FFmpeg plays the last packet to its end if the track begins with silence, and
        // version 6.1 always.
        let packet = if what.starts_with("flac") { 4608 } else { 1024 };
        assert!(
            (kept.len()..=kept.len() + packet).contains(&got.len()),
            "{what}: {} samples of track {track} instead of {}",
            got.len(),
            kept.len()
        );
        // The last packet lacks the one after it, which it is mixed with.
        let sure = kept.len().saturating_sub(1024);
        let worst = (0..sure)
            .map(|i| (got[i] - kept[i]).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-4, "{what}: track {track} is off by {worst}");
    }
}

const X264: &[&str] = &[
    "-c:v",
    "libx264",
    "-pix_fmt",
    "yuv420p",
    "-preset",
    "ultrafast",
    "-g",
    "30",
    "-keyint_min",
    "30",
    "-sc_threshold",
    "0",
];
// Without noise substitution, which makes every decode different.
const AAC: &[&str] = &["-c:a", "aac", "-aac_pns", "0"];

#[test]
fn clips_hold_exactly_the_selected_pictures_and_sound() {
    let Some(env) = Env::new("copy") else { return };
    let keyed = |codec: &[&'static str]| [codec, &["-g", "30"]].concat();
    let mut sources: Vec<(&str, Vec<&str>, bool)> = vec![
        ("b.mp4", [X264, &["-bf", "3"], AAC].concat(), true),
        ("plain.mp4", [X264, &["-bf", "0"], AAC].concat(), false),
        (
            "early.mp4",
            [X264, &["-bf", "0", "-bsf:v", "setts=dts=DTS-2"], AAC].concat(),
            false,
        ),
        ("b.mov", [X264, &["-bf", "3"], AAC].concat(), true),
        (
            "ac3.mp4",
            [X264, &["-bf", "0", "-c:a", "ac3"]].concat(),
            false,
        ),
        (
            "flac.mp4",
            [X264, &["-bf", "0", "-c:a", "flac", "-strict", "-2"]].concat(),
            false,
        ),
        ("silent.mp4", [X264, &["-bf", "2", "-an"]].concat(), true),
    ];
    if env.encoders.contains("libx265") {
        let x265 = "log-level=none:keyint=30:min-keyint=30:open-gop=0:scenecut=0";
        let args = [
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            x265,
        ];
        sources.push((
            "hevc.mp4",
            [&args[..], &["-tag:v", "hvc1"], AAC].concat(),
            true,
        ));
    }
    if env.encoders.contains("libsvtav1") {
        let args = keyed(&["-c:v", "libsvtav1", "-preset", "10"]);
        sources.push(("av1.mp4", [&args[..], AAC].concat(), false));
    }
    if env.encoders.contains("libvpx-vp9") {
        let args = keyed(&[
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
        ]);
        sources.push(("vp9.mp4", [&args[..], AAC].concat(), false));
    }
    let test = |(name, args, reordered): (&str, Vec<&str>, bool)| {
        let source = env.open(env.source(name, &args));
        let (path, index) = (&source.path, &source.index);
        assert_eq!(index.len(), 120, "{name}");
        assert_eq!(index.has_reordering, reordered, "{name}");
        let out = env.path(&format!("out.{name}"));
        // Whole GOPs, an end inside a GOP, the whole file, and a start hidden behind an edit list.
        // (Frames past the end stay only where a shown one needs them.)
        for (part, shown) in [
            (30..90, 30..90),
            (30..if reordered { 90 } else { 77 }, 30..77),
            (0..120, 0..120),
            (60..120, 71..103),
        ] {
            let what = format!("{name} {shown:?}");
            let n = cut(path, index, &[copy(part)], shown.clone(), &out)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(n, shown.len(), "{what}");
            check(&env, &source, shown, &out, &what);
        }
        // A decoder can't start between keyframes.
        assert!(cut(path, index, &[copy(31..60)], 31..60, &out).is_err());
    };
    std::thread::scope(|scope| {
        for source in sources {
            scope.spawn(|| test(source));
        }
    });
}

#[test]
fn every_track_stays_in_place() {
    let Some(env) = Env::new("tracks") else {
        return;
    };
    let base = env.source("base.mp4", &[X264, &["-bf", "0"], AAC].concat());
    let b = base.to_str().unwrap();
    let two = env.path("two.mp4");
    // The second track starts 1.3 s in, so an early cut begins with silence there.
    let args = [
        "-i",
        b,
        "-itsoffset",
        "1.3",
        "-i",
        b,
        "-map",
        "0:v",
        "-map",
        "0:a",
        "-map",
        "1:a",
        "-c",
        "copy",
        "-t",
        "4",
    ];
    env.run(&[&args[..], &[two.to_str().unwrap()]].concat());
    let two = env.open(two);
    assert_eq!(two.sounds.len(), 2);
    let out = env.path("out.mp4");
    for shown in [0..60, 30..75, 60..120] {
        let parts = [copy(shown.clone())];
        cut(&two.path, &two.index, &parts, shown.clone(), &out).unwrap();
        check(&env, &two, shown.clone(), &out, &format!("{shown:?}"));
    }
}

/// FFmpeg never writes a stream priority or a table of offsets for sound. Some recorders do.
#[test]
fn sound_that_is_described_in_other_words_is_cut() {
    let Some(env) = Env::new("sound") else { return };
    let base = env.source("base.mp4", &[X264, &["-bf", "0"], AAC].concat());
    let mut file = std::fs::read(&base).unwrap();
    // The header is at the end of the file, and the sound is its last track.
    let find = |file: &[u8], kind: &[u8]| file.windows(4).rposition(|w| w == kind).unwrap();
    let priority = find(&file, b"esds") + 15;
    assert_eq!(file[priority], 0);
    file[priority] = 16;

    let sizes = find(&file, b"stsz") - 4;
    let mut table = [
        &24u32.to_be_bytes()[..],
        b"ctts",
        &[0; 4],
        &1u32.to_be_bytes(),
    ]
    .concat();
    table.extend_from_slice(&file[sizes + 16..sizes + 20]);
    table.extend([0; 4]);
    for parent in [b"moov", b"trak", b"mdia", b"minf", b"stbl"] {
        let at = find(&file[..sizes], parent) - 4;
        let size = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) + 24;
        file[at..at + 4].copy_from_slice(&size.to_be_bytes());
    }
    file.splice(sizes..sizes, table);
    let path = env.path("other.mp4");
    std::fs::write(&path, &file).unwrap();

    let source = env.open(path);
    let out = env.path("out.mp4");
    for shown in [0..60, 30..77] {
        let what = format!("{shown:?}");
        cut(
            &source.path,
            &source.index,
            &[copy(shown.clone())],
            shown.clone(),
            &out,
        )
        .unwrap_or_else(|e| panic!("{what}: {e}"));
        check(&env, &source, shown, &out, &what);
    }

    // Offsets that move something are left to FFmpeg.
    file[sizes + 23] = 1;
    std::fs::write(&source.path, &file).unwrap();
    let e = cut(&source.path, &source.index, &[copy(30..60)], 30..60, &out).unwrap_err();
    assert!(matches!(e, CutError::Unsupported(_)), "{e}");
}

/// Sound made for a clip has to last as long as its picture. It is never left out in silence.
#[test]
fn finished_sound_has_to_fill_the_clip() {
    let Some(env) = Env::new("finished") else {
        return;
    };
    let source = env.source("a.mp4", &[X264, &["-bf", "0"], AAC].concat());
    let source = env.open(source);
    let with_sound = |args: &[&str]| {
        let sound = env.path("sound.mp4");
        let input = ["-i", source.path.to_str().unwrap(), "-vn"];
        env.run(&[&input, args, AAC, &[sound.to_str().unwrap()]].concat());
        Plan::new(&Cut {
            source: &source.path,
            index: &source.index,
            parts: &[copy(0..30), copy(60..90)],
            shown: 0..90,
            audio: Audio::File(&sound),
        })
        .map(|plan| plan.size())
    };
    with_sound(&["-t", "2"]).unwrap();
    for wrong in [&["-t", "1.8"][..], &["-t", "2", "-output_ts_offset", "0.5"]] {
        let e = with_sound(wrong).unwrap_err();
        assert!(matches!(e, CutError::Mismatch(_)), "{wrong:?}: {e}");
    }
}

/// Uneven frame times must come out as they were, not evened out.
#[test]
fn variable_frame_rates_keep_their_times() {
    let Some(env) = Env::new("vfr") else { return };
    let uneven = [
        "-vf",
        "select='mod(n+1,7)*(lt(n,40)+gt(n,55))'",
        "-fps_mode",
        "vfr",
    ];
    let source = env.source("vfr.mp4", &[X264, &uneven, &["-bf", "2"], AAC].concat());
    let source = env.open(source);
    let out = env.path("out.mp4");
    let end = source.index.len();
    let parts = [copy(30..end)];
    cut(&source.path, &source.index, &parts, 30..end - 5, &out).unwrap();
    check(&env, &source, 30..end - 5, &out, "vfr");
}

/// Frames from other files take the place of the source's, on the source's clock.
#[test]
fn encoded_frames_join_the_copied_ones() {
    let Some(env) = Env::new("encoded") else {
        return;
    };
    let mut codecs = vec![
        ("plain.mp4", [X264, &["-bf", "0"]].concat()),
        ("b.mp4", [X264, &["-bf", "3"]].concat()),
    ];
    if env.encoders.contains("libsvtav1") {
        let av1 = ["-c:v", "libsvtav1", "-preset", "10", "-g", "30"];
        codecs.push(("av1.mp4", av1.to_vec()));
    }
    for (name, codec) in codecs {
        let source = env.source(name, &[&codec, AAC].concat());
        let index = index_from_header(&source).unwrap();
        // An encoder of H.264 has to number its parameter sets differently.
        let hints = encoder_hints(&source).ok();
        assert_eq!(hints.is_some(), name != "av1.mp4", "{name}");
        let numbered = hints.map(|h| format!("sps-id={}", h.parameter_set));
        let numbered = match &numbered {
            Some(set) => vec!["-x264-params", set],
            None => Vec::new(),
        };
        // Some of its frames encoded once more, on their own.
        let encode = |file: &str, frames: Range<usize>, extra: &[&str]| {
            let (edge, input) = (env.path(file), source.to_str().unwrap());
            let (first, end) = (frames.start, frames.end);
            let pick = format!("trim=start_frame={first}:end_frame={end},setpts=PTS-STARTPTS");
            let scale = index.time_base.den.to_string();
            let args = ["-i", input, "-an", "-vf", &pick, "-crf", "40"];
            let times = ["-fps_mode", "passthrough", "-video_track_timescale", &scale];
            let clock = ["-enc_time_base", &format!("1:{scale}")];
            let out = [edge.to_str().unwrap()];
            env.run(&[&args[..], &times, &clock, &codec, extra, &out].concat());
            edge
        };
        let part = |frames: Range<usize>, edge: &Path| Part {
            frames,
            encoded: Some(edge.to_owned()),
        };
        // The copy in the middle goes on for as long as it can.
        let end = clean_end(&source, 30, 75).unwrap();
        assert_eq!(end == 75, !index.has_reordering, "{name}");
        let head = encode("head.mp4", 12..30, &numbered);
        let mut parts = vec![part(12..30, &head), copy(30..end)];
        let mut wanted = env.pictures(&head);
        let all = env.pictures(&source);
        assert_ne!(
            wanted[0], all[12],
            "{name}: the edge should not be the source itself"
        );
        wanted.extend_from_slice(&all[30..end]);
        if end < 75 {
            let tail = encode("tail.mp4", end..75, &numbered);
            parts.push(part(end..75, &tail));
            wanted.extend(env.pictures(&tail));
        }
        let out = env.path("out.mp4");
        let n =
            cut(&source, &index, &parts, 12..75, &out).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(n, 63);
        assert_eq!(env.pictures(&out), wanted, "{name}");

        // One frame short, another picture format, and the source's own parameter sets.
        let mut wrong = vec![
            encode("short.mp4", 13..30, &numbered),
            encode(
                "deep.mp4",
                12..30,
                &[&numbered[..], &["-pix_fmt", "yuv420p10le"]].concat(),
            ),
        ];
        if hints.is_some() {
            wrong.push(encode("same.mp4", 12..30, &["-bf", "1"]));
        }
        for edge in wrong {
            parts[0] = part(12..30, &edge);
            let e = cut(&source, &index, &parts, 12..75, &out).unwrap_err();
            assert!(matches!(e, CutError::Mismatch(_)), "{name} {edge:?}: {e}");
        }
    }
}

/// A copy can stop where every frame decoded so far comes before every other one.
#[test]
fn copies_stop_where_the_decoder_has_a_complete_set() {
    let Some(env) = Env::new("clean") else { return };
    // Every keyframe is followed by three frames that lean on the one after them, and so on.
    let threes = "b-adapt=0:b-pyramid=none:scenecut=0:keyint=30:min-keyint=30";
    let b = ["-bf", "3", "-x264-params", threes, "-an"];
    let b = env.source("b.mp4", &[&X264[..6], &b].concat());
    for (end, clean) in [
        (31, 31),
        (32, 31),
        (34, 31),
        (35, 35),
        (59, 59),
        (60, 60),
        (72, 69),
        (73, 73),
        (76, 73),
        (120, 120),
    ] {
        assert_eq!(clean_end(&b, 30, end).unwrap(), clean, "{end}");
    }
    let plain = env.source("plain.mp4", &[X264, &["-bf", "0", "-an"]].concat());
    assert_eq!(clean_end(&plain, 30, 77).unwrap(), 77);
    assert!(clean_end(&plain, 30, 121).is_err());
}

/// Whatever a header says, it is either declined or cut into a file that passes the check.
#[test]
fn damaged_headers_do_no_harm() {
    let Some(env) = Env::new("header") else {
        return;
    };
    let rounds = std::env::var("VIDE_FUZZ_ROUNDS").map_or(300, |n| n.parse().unwrap());
    let mut random = 0x2545_f491_4f6c_dd1du64;
    let mut random = |n: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random >> 8) as usize % n
    };
    let (bad, out) = (env.path("bad.mp4"), env.path("out.mp4"));
    let mut cuts = 0;
    for args in [&["-bf", "2"][..], &["-bf", "0", "-movflags", "+faststart"]] {
        let source = env.source("a.mp4", &[X264, args, AAC].concat());
        let good = std::fs::read(&source).unwrap();
        let index = index_from_header(&source).unwrap();
        let moov = good.windows(4).position(|w| w == b"moov").unwrap();
        let size = u32::from_be_bytes(good[moov - 4..moov].try_into().unwrap()) as usize;
        for _ in 0..rounds {
            let mut file = good.clone();
            for _ in 0..=random(3) {
                let at = moov + 4 + random(size - 12);
                let value = [
                    0,
                    1,
                    2,
                    u32::MAX,
                    1 << 31,
                    i32::MAX as u32,
                    random(1 << 32) as u32,
                ];
                match random(3) {
                    0 => file[at] ^= 1 << random(8),
                    1 => file[at] = random(256) as u8,
                    _ => file[at..at + 4].copy_from_slice(&value[random(7)].to_be_bytes()),
                }
            }
            std::fs::write(&bad, &file).unwrap();
            // The index from before the damage, and the one it leads to.
            for index in [Some(index.clone()), index_from_header(&bad)] {
                let Some(index) = index else { continue };
                let from = index.first_keyframe_at_or_after(20).unwrap_or(0);
                let end = (from + 40).min(index.len());
                let parts = [copy(from..end)];
                let done = cut(&bad, &index, &parts, from..end, &out);
                cuts += usize::from(done.is_ok());
                let _ = clean_end(&bad, from, end);
                let _ = encoder_hints(&bad);
            }
        }
    }
    assert!(cuts > 0, "no damaged file could be cut");
}

#[test]
fn files_that_need_ffmpeg_are_declined() {
    let Some(env) = Env::new("declined") else {
        return;
    };
    let base = env.source("base.mp4", &[X264, &["-bf", "0"], AAC].concat());
    let index = index_from_header(&base).unwrap();
    let b = base.to_str().unwrap();
    let out = env.path("out.mp4");
    let srt = env.path("s.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:03,000\nhello\n").unwrap();
    let meta = env.path("m.txt");
    let chapter = "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=2000\ntitle=One\n";
    std::fs::write(&meta, format!(";FFMETADATA1\n{chapter}")).unwrap();
    let s = srt.to_str().unwrap();
    let m = meta.to_str().unwrap();
    let cases: [(&str, &[&str]); 3] = [
        (
            "subtitles.mp4",
            &[
                "-i", b, "-i", s, "-map", "0", "-map", "1", "-c", "copy", "-c:s", "mov_text",
            ],
        ),
        (
            "chapters.mp4",
            &["-i", b, "-i", m, "-map_chapters", "1", "-c", "copy"],
        ),
        ("pcm.mov", &["-i", b, "-c:v", "copy", "-c:a", "pcm_s16le"]),
    ];
    for (name, args) in cases {
        let file = env.path(name);
        env.run(&[args, &[file.to_str().unwrap()]].concat());
        let e = cut(&file, &index, &[copy(30..60)], 30..60, &out).unwrap_err();
        assert!(matches!(e, CutError::Unsupported(_)), "{name}: {e}");
        assert!(!out.exists(), "{name}: nothing may be written");
    }
    // Another file than the one that was indexed.
    let other = env.source(
        "other.mp4",
        &[X264, &["-bf", "0", "-crf", "40"], AAC].concat(),
    );
    let e = cut(&other, &index, &[copy(30..60)], 30..60, &out).unwrap_err();
    assert!(matches!(e, CutError::Unsupported(_)), "{e}");
}

/// I-frames that aren't a clean start carry the same keyframe flag in some recorders' files.
#[test]
fn open_gops_are_not_cut_at_their_keyframes() {
    let Some(env) = Env::new("open") else { return };
    let open = [
        "-bf",
        "3",
        "-x264-params",
        "open-gop=1:keyint=30:min-keyint=30:scenecut=0",
    ];
    let source = env.source("open.mp4", &[&X264[..6], &open, AAC].concat());
    let index = index_from_header(&source).unwrap();
    let k = index.first_keyframe_at_or_after(20).expect("a keyframe");
    let out = env.path("out.mp4");
    let e = cut(&source, &index, &[copy(k..index.len())], k..k + 25, &out).unwrap_err();
    assert!(matches!(e, CutError::Unsupported(_)), "{e}");
}

#[test]
fn a_damaged_copy_is_noticed() {
    let Some(env) = Env::new("damaged") else {
        return;
    };
    let source = env.source("a.mp4", &[X264, &["-bf", "2"], AAC].concat());
    let index = index_from_header(&source).unwrap();
    let out = env.path("out.mp4");
    let cancel = AtomicBool::new(false);
    let parts = [copy(30..90)];
    let plan = Plan::new(&Cut {
        source: &source,
        index: &index,
        parts: &parts,
        shown: 30..90,
        audio: Audio::Source,
    })
    .unwrap();
    plan.write(&out, &cancel, &|_| {}).unwrap();
    assert_eq!(plan.check(&out, &cancel).unwrap(), 60);
    let good = std::fs::read(&out).unwrap();
    // One bit in the middle, in the last byte, in the header; and a missing end.
    for at in [good.len() / 2, good.len() - 1, 300] {
        let mut bad = good.clone();
        bad[at] ^= 1;
        std::fs::write(&out, bad).unwrap();
        assert!(plan.check(&out, &cancel).is_err(), "byte {at}");
    }
    std::fs::write(&out, &good[..good.len() - 10]).unwrap();
    assert!(plan.check(&out, &cancel).is_err());
    std::fs::write(&out, &good).unwrap();
    assert!(plan.check(&out, &cancel).is_ok());

    let cancelled = AtomicBool::new(true);
    std::fs::remove_file(&out).unwrap();
    assert!(matches!(
        plan.write(&out, &cancelled, &|_| {}),
        Err(CutError::Cancelled)
    ));
}

#[test]
#[ignore = "set VIDE_CUT_BENCH to a video file"]
fn benchmark_cut() {
    let source = PathBuf::from(std::env::var_os("VIDE_CUT_BENCH").unwrap());
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    let cancel = AtomicBool::new(false);
    let t = Instant::now();
    let index = index_from_header(&source).expect("plain MP4");
    println!("index {:.1} ms, {} frames", ms(t), index.len());
    let first = index.last_keyframe_at_or_before(index.len() / 3).unwrap();
    for frames in [600, 1800, 7200, index.len()] {
        let end = (first + frames).min(index.len());
        for _ in 0..3 {
            let out = std::env::temp_dir().join(format!("vide_cut_{}.mp4", std::process::id()));
            let _ = std::fs::remove_file(&out);
            let t = Instant::now();
            let plan = Plan::new(&Cut {
                source: &source,
                index: &index,
                parts: &[copy(first..end)],
                shown: first..end,
                audio: Audio::Source,
            })
            .unwrap();
            let planned = ms(t);
            let t = Instant::now();
            plan.write(&out, &cancel, &|_| {}).unwrap();
            let written = ms(t);
            let t = Instant::now();
            assert_eq!(plan.check(&out, &cancel).unwrap(), end - first);
            println!(
                "{:6} frames, {:7.1} MB: plan {planned:5.1} ms, write {written:6.1} ms, check {:5.1} ms",
                end - first,
                plan.size() as f64 / 1e6,
                ms(t)
            );
            let _ = std::fs::remove_file(&out);
        }
    }
}
