//! Several kept parts exported as one clip: every output frame must be the right source frame,
//! at the right time, with its own sound.
use ffmpeg_worker::{
    PartCache, discover_tools, execute_export_spans, plan_export_spans, prepare_export,
};
use media_core::{
    CodecCapabilityTable, CustomSettings, EncoderProfileTable, ExportMode, ExportOptions,
    ExportPlan, FileFingerprint, FrameIndex, FrameRef, GifSettings, MediaProbeInfo, Preset,
    RequestedExportMode, TrimSelection,
};
use media_index::{build_frame_index, probe_media};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

const W: usize = 160;
const H: usize = 90;
const RATE: usize = 8000;

struct Env {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    dir: tempfile::TempDir,
}

struct Source {
    path: PathBuf,
    probe: MediaProbeInfo,
    index: FrameIndex,
    frames: Vec<u8>,
}

struct Joined {
    path: PathBuf,
    plan: ExportPlan,
    mode: ExportMode,
    note: Option<String>,
    /// What the export said it was doing.
    stages: Vec<String>,
}

impl Joined {
    /// Whether this process put the file together. FFmpeg only gives the media of large files a
    /// size of 64 bits.
    fn in_process(&self) -> bool {
        let file = std::fs::read(&self.path).unwrap();
        let mut at = 0;
        while let Some((size, kind)) = file.get(at..at + 8).map(|head| head.split_at(4)) {
            let size = u32::from_be_bytes(size.try_into().unwrap());
            if kind == b"mdat" {
                return size == 1;
            }
            at += size as usize;
        }
        false
    }
}

impl Env {
    fn new() -> Self {
        let tools = discover_tools();
        Self {
            ffmpeg: tools.ffmpeg.expect("ffmpeg in runtime/ or PATH"),
            ffprobe: tools.ffprobe.expect("ffprobe in runtime/ or PATH"),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn run(&self, args: &[&str]) -> Vec<u8> {
        let out = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-nostdin", "-y", "-v", "error"])
            .args(args)
            .output()
            .expect("run ffmpeg");
        assert!(
            out.status.success(),
            "ffmpeg {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    /// Ten seconds at 30 fps with noise, which only matches itself at the right moment.
    fn source(&self, name: &str, args: &[&str]) -> Source {
        self.source_with(name, "testsrc2=s=320x180:r=30:d=10", args)
    }

    fn source_with(&self, name: &str, video: &str, args: &[&str]) -> Source {
        let path = self.dir.path().join(name);
        let mut all = vec![
            "-f",
            "lavfi",
            "-i",
            video,
            "-f",
            "lavfi",
            "-i",
            "anoisesrc=c=pink:r=48000:d=10:seed=7:a=0.4",
        ];
        all.extend_from_slice(args);
        all.push(path.to_str().unwrap());
        self.run(&all);
        self.open(&path)
    }

    fn open(&self, path: &Path) -> Source {
        Source {
            path: path.to_path_buf(),
            probe: probe_media(&self.ffprobe, path).expect("probe"),
            index: build_frame_index(&self.ffprobe, path, &AtomicBool::new(false)).expect("index"),
            frames: self.gray(path),
        }
    }

    fn gray(&self, path: &Path) -> Vec<u8> {
        self.run(&[
            "-i",
            path.to_str().unwrap(),
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-vf",
            &format!("scale={W}:{H}:flags=area"),
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
    }

    /// Checksum of every decoded picture.
    fn hashes(&self, path: &Path) -> Vec<String> {
        let input = ["-i", path.to_str().unwrap(), "-map", "0:v"];
        let output = ["-fps_mode", "passthrough", "-f", "framemd5", "pipe:1"];
        String::from_utf8(self.run(&[&input[..], &output].concat()))
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.rsplit(',').next().unwrap().trim().to_string())
            .collect()
    }

    fn has_encoder(&self, name: &str) -> bool {
        let list = String::from_utf8(self.run(&["-encoders"])).unwrap();
        let found = list.contains(name);
        if !found {
            eprintln!("no {name} in this FFmpeg; skipped");
        }
        found
    }

    fn sound(&self, path: &Path, track: usize) -> Vec<f32> {
        self.run(&[
            "-i",
            path.to_str().unwrap(),
            "-map",
            &format!("0:a:{track}"),
            "-af",
            "aresample=async=1:first_pts=0",
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ])
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
    }

    fn join(
        &self,
        src: &Source,
        parts: &[(usize, usize)],
        mode: RequestedExportMode,
        name: &str,
    ) -> Joined {
        self.join_with(src, parts, mode, name, None)
    }

    /// Joins with a cache that has been prepared for it.
    fn join_with(
        &self,
        src: &Source,
        parts: &[(usize, usize)],
        mode: RequestedExportMode,
        name: &str,
        prepared: Option<&PartCache>,
    ) -> Joined {
        let spans: Vec<TrimSelection> = parts
            .iter()
            .map(|&(a, b)| TrimSelection {
                source_path: src.path.clone(),
                fingerprint: FileFingerprint::from_path(&src.path).unwrap(),
                in_frame: FrameRef {
                    index: a,
                    ts: src.index.timestamp(a).unwrap(),
                },
                out_frame: FrameRef {
                    index: b,
                    ts: src.index.timestamp(b).unwrap(),
                },
                out_exclusive: src.index.exclusive_end(b).unwrap(),
            })
            .collect();
        let path = self.dir.path().join(name);
        let options = ExportOptions {
            requested_mode: mode,
            gif: GifSettings::default(),
            output_path: path.clone(),
            edit_list: false,
            hardware_decode: true,
        };
        let (caps, encs) = (
            CodecCapabilityTable::default(),
            EncoderProfileTable::default(),
        );
        let plan = plan_export_spans(
            &spans,
            &src.index,
            Some(&src.probe),
            &options,
            &caps,
            &encs,
            &[],
            false,
        );
        if let Some(cache) = prepared {
            prepare_export(
                &self.ffmpeg,
                &self.ffprobe,
                &src.path,
                &plan,
                &src.index,
                cache,
                &AtomicBool::new(false),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        let (tx, progress) = crossbeam_channel::unbounded();
        let done = execute_export_spans(
            &self.ffmpeg,
            &self.ffprobe,
            &spans,
            &src.index,
            Some(&src.probe),
            &options,
            &caps,
            &encs,
            &[],
            prepared.unwrap_or(&PartCache::default()),
            Some(&tx),
            &AtomicBool::new(false),
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        // Nothing may be left beside the finished file.
        let stray = std::fs::read_dir(self.dir.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".vide-")
            })
            .count();
        assert_eq!(stray, 0, "{name}: staging folder left behind");
        Joined {
            path,
            plan,
            mode: done.actual_mode,
            note: done.fallback_note,
            stages: progress.try_iter().map(|p| p.stage).collect(),
        }
    }

    /// Every output frame shows its source frame better than either neighbour, and starts when
    /// the parts before it end.
    fn check_video(&self, src: &Source, out: &Joined, parts: &[(usize, usize)]) {
        let got = self.gray(&out.path);
        let expected: Vec<usize> = parts.iter().flat_map(|&(a, b)| a..=b).collect();
        let size = W * H;
        assert_eq!(got.len() / size, expected.len(), "frame count");
        let frame = |i: usize| &src.frames[i * size..(i + 1) * size];
        let error = |a: &[u8], b: &[u8]| -> u64 {
            a.iter()
                .zip(b)
                .map(|(x, y)| (*x as i64 - *y as i64).pow(2) as u64)
                .sum()
        };
        let total = src.frames.len() / size;
        for (n, &want) in expected.iter().enumerate() {
            let shown = &got[n * size..(n + 1) * size];
            let own = error(shown, frame(want));
            for other in [want.wrapping_sub(1), want + 1] {
                if other < total {
                    assert!(
                        own < error(shown, frame(other)),
                        "output frame {n} looks like source {other}, not {want}"
                    );
                }
            }
        }

        let index = build_frame_index(&self.ffprobe, &out.path, &AtomicBool::new(false)).unwrap();
        let us = |i: &FrameIndex, k: usize| i.timestamp(k).unwrap().to_micros();
        let (mut offset, mut n) = (0, 0);
        for &(a, b) in parts {
            for k in a..=b {
                let want = offset + us(&src.index, k) - us(&src.index, a);
                let is = us(&index, n) - us(&index, 0);
                assert!(
                    (want - is).abs() <= 1500,
                    "output frame {n} at {is} us, expected {want}"
                );
                n += 1;
            }
            offset += src.index.exclusive_end(b).unwrap().to_micros() - us(&src.index, a);
        }
    }

    /// The middle of every part must sound like the same moment of the source.
    fn check_sound(&self, src: &Source, out: &Joined, parts: &[(usize, usize)], track: usize) {
        let (source, got) = (self.sound(&src.path, track), self.sound(&out.path, track));
        let at = |us: i64| (us as f64 * RATE as f64 / 1e6) as usize;
        let origin = src.probe.start_time_us.unwrap_or(0);
        // MPEG-TS can't hide AAC's lead-in, so its video starts one audio frame into the file.
        let probe = probe_media(&self.ffprobe, &out.path).unwrap();
        let index = build_frame_index(&self.ffprobe, &out.path, &AtomicBool::new(false)).unwrap();
        let lead = index.first_pts_us() - probe.start_time_us.unwrap_or(0);
        let mut offset = 0;
        for &(a, b) in parts {
            let start = src.index.timestamp(a).unwrap().to_micros() - origin;
            let len = src.index.exclusive_end(b).unwrap().to_micros() - origin - start;
            let window = at(len.min(400_000)) / 2;
            if window > 400 {
                let (s, g) = (at(start + len / 4), at(lead + offset + len / 4));
                let reference = &source[s..s + window];
                let score = |lag: i64| -> f32 {
                    let from = (g as i64 + lag) as usize;
                    let Some(x) = got.get(from..from + window) else {
                        return -1.0;
                    };
                    let dot: f32 = x.iter().zip(reference).map(|(a, b)| a * b).sum();
                    let norm = |v: &[f32]| v.iter().map(|a| a * a).sum::<f32>().sqrt();
                    dot / (norm(x) * norm(reference)).max(1e-6)
                };
                let best = (-(g.min(240) as i64)..=240)
                    .max_by(|x, y| score(*x).total_cmp(&score(*y)))
                    .unwrap();
                assert!(
                    score(best) > 0.9,
                    "part {a}-{b}: wrong sound ({})",
                    score(best)
                );
                assert!(
                    best.abs() <= 40,
                    "part {a}-{b}: sound off by {} ms",
                    best as f32 * 1000.0 / RATE as f32
                );
            }
            offset += len;
        }
        let secs = got.len() as f64 / RATE as f64;
        assert!(
            (secs - (lead + offset) as f64 / 1e6).abs() < 0.06,
            "sound lasts {secs} s of {offset} us"
        );
    }

    fn probe_text(&self, path: &Path, args: &[&str]) -> String {
        let out = Command::new(&self.ffprobe)
            .args(["-v", "error"])
            .args(args)
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
}

const X264: &[&str] = &[
    "-c:v",
    "libx264",
    "-pix_fmt",
    "yuv420p",
    "-g",
    "30",
    "-bf",
    "2",
    "-preset",
    "ultrafast",
    "-crf",
    "18",
    "-c:a",
    "aac",
];
/// Edges inside GOPs, one part inside a single GOP, and a one-frame part.
const PARTS: &[(usize, usize)] = &[(10, 99), (125, 134), (171, 171), (200, 280)];

const AV1: &[&str] = &[
    "-c:v",
    "libsvtav1",
    "-g",
    "30",
    "-preset",
    "10",
    "-c:a",
    "aac",
];

const fn custom(preset: Preset, fps: u32) -> RequestedExportMode {
    RequestedExportMode::Custom(CustomSettings {
        preset,
        fps,
        resolution: 0,
        target_kb: 700,
        fast: false,
    })
}

#[test]
fn h264_joins_copy_whole_gops_and_encode_only_the_edges() {
    let env = Env::new();
    let src = env.source("a.mp4", X264);
    let out = env.join(&src, PARTS, RequestedExportMode::Native, "out.mp4");
    assert_eq!(
        (out.mode, out.note.as_deref()),
        (ExportMode::Smart, None),
        "{}",
        out.plan.ui_label
    );
    assert!(out.in_process());
    env.check_video(&src, &out, PARTS);
    env.check_sound(&src, &out, PARTS, 0);

    // The frames between the keyframes are the original packets, bit for bit.
    let (a, b) = (env.hashes(&src.path), env.hashes(&out.path));
    assert_eq!(a[30..90], b[20..80]);

    // On keyframes nothing is encoded at all.
    let aligned = [(30, 89), (150, 209)];
    let out = env.join(&src, &aligned, RequestedExportMode::Native, "aligned.mp4");
    assert!(
        out.plan.ui_label.contains("LOSSLESS"),
        "{}",
        out.plan.ui_label
    );
    assert!(out.in_process());
    let b = env.hashes(&out.path);
    assert_eq!(a[30..90], b[..60]);
    assert_eq!(a[150..210], b[60..]);
    env.check_sound(&src, &out, &aligned, 0);
}

#[test]
fn exact_cuts_of_one_selection_encode_only_the_edges() {
    let env = Env::new();
    let ordered = [X264, &["-bf", "0"]].concat();
    // Like the AMD encoders write it: every frame is decoded two frames early, in order.
    let early = [AV1, &["-bsf:v", "setts=dts=DTS-2"]].concat();
    let mut sources = vec![("b.mp4", X264), ("plain.mp4", &ordered)];
    if env.has_encoder("libsvtav1") {
        sources.extend([("av1.mp4", AV1), ("early.mp4", &early)]);
    }
    for (name, args) in sources {
        let src = env.source(name, args);
        assert_eq!(src.index.has_reordering, name == "b.mp4", "{name}");
        let all = env.hashes(&src.path);
        // Between two GOPs, from a keyframe into a GOP, and inside one GOP.
        for (a, b, mode) in [
            (10, 99, ExportMode::Smart),
            (60, 157, ExportMode::Smart),
            (125, 134, ExportMode::Full),
        ] {
            let what = format!("{name} {a}-{b}");
            let out = env.join(
                &src,
                &[(a, b)],
                RequestedExportMode::Native,
                &format!("{a}.{name}"),
            );
            println!("{what}: {:?} {}", out.mode, out.plan.ui_label);
            // Without B-frames a copy can stop anywhere.
            let copy = a == 60 && !src.index.has_reordering;
            let mode = if copy { ExportMode::Copy } else { mode };
            assert_eq!((out.mode, &out.note), (mode, &None), "{what}");
            assert!(out.in_process(), "{what}");
            env.check_video(&src, &out, &[(a, b)]);
            env.check_sound(&src, &out, &[(a, b)], 0);
            // All frames from the first keyframe on are the original ones, up to the last GOP if
            // there are B-frames.
            let start = a.next_multiple_of(30);
            let end = if src.index.has_reordering {
                b / 30 * 30
            } else {
                b + 1
            };
            if start < end {
                let got = env.hashes(&out.path);
                assert_eq!(got[start - a..end - a], all[start..end], "{what}");
            }
        }
    }
}

#[test]
fn prepared_parts_are_not_encoded_again() {
    let env = Env::new();
    let src = env.source("a.mp4", X264);
    let encoded = |out: &Joined| out.stages.iter().any(|s| s.starts_with("Encoding"));
    for (name, parts) in [("one", &PARTS[..1]), ("joined", PARTS)] {
        let plain = env.join(
            &src,
            parts,
            RequestedExportMode::Native,
            &format!("{name}.mp4"),
        );
        assert!(encoded(&plain) && plain.in_process(), "{name}");
        let cache = PartCache::default();
        for run in ["prepared", "again"] {
            let name = format!("{name}.{run}.mp4");
            let out = env.join_with(
                &src,
                parts,
                RequestedExportMode::Native,
                &name,
                Some(&cache),
            );
            assert!(!encoded(&out), "{name}: {:?}", out.stages);
            assert!(out.in_process(), "{name}");
            env.check_video(&src, &out, parts);
            env.check_sound(&src, &out, parts, 0);
        }
    }
}

/// Some recorders name the colour range, which x264 doesn't do by itself. FFmpeg starts its filters
/// again where that changes, so an exported clip has to be the same throughout, and exports of
/// clips that aren't have to go on.
#[test]
fn clips_of_two_encoders_can_be_exported_again() {
    let env = Env::new();
    let ranged = ["-bf", "0", "-x264-params", "videoformat=component"];
    let src = env.source("ranged.mp4", &[X264, &ranged].concat());
    let clip = env.join(&src, &[(10, 99)], RequestedExportMode::Native, "clip.mp4");
    assert_eq!((clip.mode, clip.in_process()), (ExportMode::Smart, true));
    let show = ["-select_streams", "v:0", "-show_entries"];
    let ranges = [&show[..], &["frame=color_range", "-of", "csv=p=0"]].concat();
    let ranges = env.probe_text(&clip.path, &ranges);
    assert_eq!(ranges.lines().count(), 90);
    assert!(ranges.lines().all(|l| l.starts_with("tv")), "{ranges}");

    // The same video with the range named from its third second on.
    let plain = env.source("plain.mp4", &[X264, &["-bf", "0", "-an"]].concat());
    let file = |name: &str| env.dir.path().join(name).to_str().unwrap().to_owned();
    let (from, to) = (file("plain.mp4"), [file("a.ts"), file("b.ts")]);
    let named = "h264_metadata=video_full_range_flag=0";
    env.run(&["-i", &from, "-c", "copy", "-t", "2", &to[0]]);
    env.run(&[
        "-ss", "2", "-i", &from, "-c", "copy", "-bsf:v", named, &to[1],
    ]);
    let list = file("list.txt");
    std::fs::write(&list, "file 'a.ts'\nfile 'b.ts'\n").unwrap();
    let mixed = file("mixed.mp4");
    env.run(&["-f", "concat", "-i", &list, "-c", "copy", &mixed]);
    let mixed = env.open(Path::new(&mixed));
    assert_eq!(mixed.frames.len(), plain.frames.len());
    let parts = [(40, 100), (150, 180)];
    let frames = 61 + 31;
    for (count, parts) in [(61, &parts[..1]), (frames, &parts)] {
        let name = format!("{count}.mp4");
        let out = env.join(&mixed, parts, custom(Preset::High, 0), &name);
        env.check_video(&plain, &out, parts);
        let name = format!("{count}.gif");
        let out = env.join(&mixed, parts, RequestedExportMode::Gif, &name);
        let shown = env.gray(&out.path).len() / (W * H);
        assert!(shown.abs_diff(count / 2) <= 1, "{shown} of {count}");
    }
}

#[test]
fn touching_parts_export_like_one_selection() {
    let env = Env::new();
    let src = env.source("a.mp4", X264);
    let out = env.join(
        &src,
        &[(100, 149), (30, 60), (61, 99)],
        RequestedExportMode::Native,
        "out.mp4",
    );
    assert!(out.plan.spans.is_empty());
    assert_eq!(out.mode, ExportMode::Copy);
    env.check_video(&src, &out, &[(30, 149)]);
}

#[test]
fn other_codecs_and_containers_join() {
    let env = Env::new();
    for (name, args) in [
        (
            "hevc.mp4",
            &[
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-x265-params",
                "log-level=error:keyint=30:min-keyint=30:open-gop=0",
                "-tag:v",
                "hvc1",
                "-c:a",
                "aac",
            ][..],
        ),
        (
            "vp9.webm",
            &[
                "-c:v",
                "libvpx-vp9",
                "-g",
                "30",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
                "-c:a",
                "libopus",
            ],
        ),
        (
            "av1.mkv",
            &[
                "-c:v",
                "libsvtav1",
                "-g",
                "30",
                "-preset",
                "10",
                "-c:a",
                "flac",
            ],
        ),
        ("av1.mp4", AV1),
        ("prores.mov", &["-c:v", "prores_ks", "-c:a", "pcm_s16le"]),
        ("h264.mkv", X264),
        ("h264.ts", X264),
    ] {
        // AV1 is always encoded with SVT-AV1, which small FFmpeg builds leave out.
        if name.starts_with("av1") && !env.has_encoder("libsvtav1") {
            continue;
        }
        let src = env.source(name, args);
        for (kind, parts) in [("aligned", &[(30, 89), (180, 239)][..]), ("free", PARTS)] {
            println!("{name} {kind}");
            let ext = name.rsplit('.').next().unwrap();
            let out = env.join(
                &src,
                parts,
                RequestedExportMode::Native,
                &format!("{name}.{kind}.{ext}"),
            );
            println!("  {:?} {} {:?}", out.mode, out.plan.ui_label, out.note);
            if kind == "aligned" || name == "av1.mp4" {
                assert_eq!((out.mode, &out.note), (ExportMode::Smart, &None), "{name}");
            }
            let cut = ext == "mp4" && (kind == "aligned" || name == "av1.mp4");
            assert_eq!(out.in_process(), cut, "{name} {kind}");
            env.check_video(&src, &out, parts);
            env.check_sound(&src, &out, parts, 0);
            if name == "hevc.mp4" {
                assert_eq!(
                    env.probe_text(
                        &out.path,
                        &[
                            "-select_streams",
                            "v:0",
                            "-show_entries",
                            "stream=codec_tag_string",
                            "-of",
                            "csv=p=0"
                        ]
                    ),
                    "hvc1"
                );
            }
        }
    }
}

#[test]
fn variable_rate_rotation_and_silence_survive_a_join() {
    let env = Env::new();
    // Uneven frame times: 30 fps with every fifth frame missing and a slow stretch.
    let vfr = env.source(
        "vfr.mp4",
        &[
            &[
                "-vf",
                "select='mod(n,5)*(lt(t,4)+gt(t,6)+not(mod(n,3)))'",
                "-fps_mode",
                "vfr",
            ],
            X264,
        ]
        .concat(),
    );
    let parts = [(7, 60), (88, 110), (140, 170)];
    for (mode, name) in [
        (RequestedExportMode::Native, "vfr_native.mp4"),
        (custom(Preset::High, 0), "vfr_custom.mp4"),
    ] {
        let out = env.join(&vfr, &parts, mode, name);
        env.check_video(&vfr, &out, &parts);
        env.check_sound(&vfr, &out, &parts, 0);
    }

    let plain = env.source("plain.mp4", &[&["-an"], &X264[..12]].concat());
    let rotated = env.dir.path().join("rotated.mp4");
    env.run(&[
        "-display_rotation",
        "90",
        "-i",
        plain.path.to_str().unwrap(),
        "-c",
        "copy",
        rotated.to_str().unwrap(),
    ]);
    let src = env.open(&rotated);
    let out = env.join(&src, PARTS, RequestedExportMode::Native, "rotated_out.mp4");
    assert_eq!(out.mode, ExportMode::Smart);
    env.check_video(&src, &out, PARTS);
    let probe = probe_media(&env.ffprobe, &out.path).unwrap();
    assert_eq!(probe.video.unwrap().rotation.rem_euclid(360), 90);
    assert!(probe.audio_streams.is_empty());
}

#[test]
fn tracks_chapters_and_late_audio_keep_their_place() {
    let env = Env::new();
    let base = env.source("base.mkv", X264);
    let meta = env.dir.path().join("meta.txt");
    std::fs::write(
        &meta,
        ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=3500\ntitle=One\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=3500\nEND=4000\ntitle=Gone\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=4000\nEND=10000\ntitle=Two; three\n",
    )
    .unwrap();
    let path = env.dir.path().join("two.mkv");
    let b = base.path.to_str().unwrap();
    env.run(&[
        "-i",
        b,
        "-itsoffset",
        "2.5",
        "-i",
        b,
        "-i",
        meta.to_str().unwrap(),
        "-map",
        "0:v",
        "-map",
        "0:a",
        "-map",
        "1:a",
        "-map_chapters",
        "2",
        "-c",
        "copy",
        "-metadata:s:a:0",
        "language=eng",
        "-metadata:s:a:1",
        "language=jpn",
        "-metadata:s:a:1",
        "title=Late",
        "-t",
        "10",
        path.to_str().unwrap(),
    ]);
    let src = env.open(&path);
    let parts = [(15, 100), (150, 260)];
    let out = env.join(&src, &parts, RequestedExportMode::Native, "two_out.mkv");
    env.check_video(&src, &out, &parts);
    env.check_sound(&src, &out, &parts, 0);
    let probe = probe_media(&env.ffprobe, &out.path).unwrap();
    let langs: Vec<_> = probe
        .audio_streams
        .iter()
        .map(|a| (a.language.clone().unwrap_or_default(), a.title.clone()))
        .collect();
    assert_eq!(
        langs,
        [("eng".into(), None), ("jpn".into(), Some("Late".into()))]
    );
    let chapters = env.probe_text(
        &out.path,
        &[
            "-show_entries",
            "chapter=start_time,end_time:chapter_tags=title",
            "-of",
            "csv=p=0",
        ],
    );
    let lines: Vec<&str> = chapters.lines().map(str::trim).collect();
    assert_eq!(lines.len(), 2, "{chapters}");
    assert!(lines[0].starts_with("0.000000,2.86"), "{chapters}");
    assert!(
        lines[1].starts_with("2.86") && lines[1].ends_with("Two; three"),
        "{chapters}"
    );
}

#[test]
fn custom_and_gif_join_directly_and_through_an_intermediate() {
    let env = Env::new();
    let src = env.source("a.mp4", X264);
    let many: Vec<(usize, usize)> = (0..12).map(|i| (i * 24 + 3, i * 24 + 14)).collect();
    for (label, parts) in [("few", PARTS), ("many", &many)] {
        let frames: usize = parts.iter().map(|(a, b)| b - a + 1).sum();
        let out = env.join(
            &src,
            parts,
            custom(Preset::High, 0),
            &format!("{label}.mp4"),
        );
        env.check_video(&src, &out, parts);
        env.check_sound(&src, &out, parts, 0);

        let out = env.join(
            &src,
            parts,
            custom(Preset::Target, 15),
            &format!("{label}_15.mp4"),
        );
        assert!(out.path.metadata().unwrap().len() <= 700_000);
        let shown = env.gray(&out.path).len() / (W * H);
        assert!(
            shown.abs_diff(frames / 2) <= 1,
            "{label}: {shown} of {frames} at half rate"
        );

        let out = env.join(
            &src,
            parts,
            RequestedExportMode::Gif,
            &format!("{label}.gif"),
        );
        let shown = env.gray(&out.path).len() / (W * H);
        assert!(
            shown.abs_diff(frames / 2) <= 1,
            "{label} gif: {shown} of {frames}"
        );
    }
}

/// v0.4.1 started GIFs at the keyframe before IN, ran them to the end of the file, and failed
/// outright when IN was not a keyframe.
#[test]
fn a_gif_of_one_selection_starts_at_in_and_stops_at_out() {
    let env = Env::new();
    for name in ["a.mp4", "a.ts"] {
        let src = env.source(name, X264);
        for (a, b) in [(45, 74), (60, 89)] {
            let out = env.join(
                &src,
                &[(a, b)],
                RequestedExportMode::Gif,
                &format!("{name}{a}.gif"),
            );
            let frames = env.gray(&out.path);
            let size = W * H;
            assert_eq!(frames.len() / size, 15, "{name} {a}-{b}");
            let error = |i: usize| -> u64 {
                frames[..size]
                    .iter()
                    .zip(&src.frames[i * size..(i + 1) * size])
                    .map(|(x, y)| (*x as i64 - *y as i64).pow(2) as u64)
                    .sum()
            };
            let best = (a - 10..a + 10).min_by_key(|&i| error(i)).unwrap();
            assert!(
                best.abs_diff(a) <= 1,
                "{name}: GIF starts on {best}, not {a}"
            );
        }
    }
}
