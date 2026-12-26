//! End-to-end regression tests for frame selection, stream copy and re-encoding.
use ffmpeg_worker::{discover_tools, execute_export, plan_export, verify_export_frames};
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, FileFingerprint,
    FrameIndex, FrameRef, GifSettings, MediaProbeInfo, RequestedExportMode, TrimSelection,
};
use media_index::{build_frame_index, probe_media};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

struct Env {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Self {
        let tools = discover_tools();
        let dir = std::env::temp_dir().join(format!("vide_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            ffmpeg: tools.ffmpeg.expect("ffmpeg in runtime/ or PATH"),
            ffprobe: tools.ffprobe.expect("ffprobe in runtime/ or PATH"),
            dir,
        }
    }

    fn ffmpeg(&self, args: &[&str]) {
        let status = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-nostdin", "-y", "-v", "error"])
            .args(args)
            .status()
            .expect("run ffmpeg");
        assert!(status.success(), "ffmpeg {args:?} failed");
    }

    /// 320x180 H.264, 30 fps, keyframe every 30 frames, B-frames, AAC audio.
    fn h264_fixture(&self, name: &str, extra_out: &[&str]) -> PathBuf {
        let out = self.dir.join(name);
        let mut args = vec![
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=5",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
            "-keyint_min",
            "30",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
        ];
        args.extend_from_slice(extra_out);
        args.push(out.to_str().unwrap());
        self.ffmpeg(&args);
        out
    }

    fn analyse(&self, src: &Path) -> (MediaProbeInfo, FrameIndex) {
        let cancel = AtomicBool::new(false);
        let probe = probe_media(&self.ffprobe, src).expect("probe");
        let index = build_frame_index(&self.ffprobe, src, &cancel).expect("index");
        (probe, index)
    }

    #[allow(clippy::too_many_arguments)]
    fn export(
        &self,
        src: &Path,
        probe: &MediaProbeInfo,
        index: &FrameIndex,
        in_idx: usize,
        out_idx: usize,
        out_name: &str,
        expect: ExportMode,
    ) -> PathBuf {
        self.export_planned(src, probe, index, in_idx, out_idx, out_name, expect, expect)
    }

    /// Native export with the MP4/MOV edit-list option on.
    fn export_edit_list(
        &self,
        src: &Path,
        index: &FrameIndex,
        probe: &MediaProbeInfo,
        in_idx: usize,
        out_idx: usize,
        out_name: &str,
    ) -> (PathBuf, media_core::ExportPlan) {
        let sel = TrimSelection {
            source_path: src.to_path_buf(),
            fingerprint: FileFingerprint::from_path(src).unwrap(),
            in_frame: FrameRef {
                index: in_idx,
                ts: index.timestamp(in_idx).unwrap(),
            },
            out_frame: FrameRef {
                index: out_idx,
                ts: index.timestamp(out_idx).unwrap(),
            },
            out_exclusive: index.exclusive_end(out_idx).unwrap(),
        };
        let out = self.dir.join(out_name);
        let opts = ExportOptions {
            requested_mode: RequestedExportMode::Native,
            gif: GifSettings::default(),
            output_path: out.clone(),
            edit_list: true,
            hardware_decode: true,
        };
        let caps = CodecCapabilityTable::default();
        let encs = EncoderProfileTable::default();
        let plan = plan_export(&sel, index, Some(probe), &opts, &caps, &encs, &[]);
        let res = execute_export(
            &self.ffmpeg,
            &self.ffprobe,
            &sel,
            index,
            Some(probe),
            &opts,
            &caps,
            &encs,
            &[],
            None,
            &AtomicBool::new(false),
        )
        .expect("export");
        assert_eq!(
            res.actual_mode,
            ExportMode::Copy,
            "fell back: {:?}",
            res.fallback_note
        );
        assert!(res.fallback_note.is_none(), "{:?}", res.fallback_note);
        (out, plan)
    }

    /// Like `export`, when the executor is expected to change the planned mode.
    #[allow(clippy::too_many_arguments)]
    fn export_planned(
        &self,
        src: &Path,
        probe: &MediaProbeInfo,
        index: &FrameIndex,
        in_idx: usize,
        out_idx: usize,
        out_name: &str,
        planned: ExportMode,
        expect: ExportMode,
    ) -> PathBuf {
        let sel = TrimSelection {
            source_path: src.to_path_buf(),
            fingerprint: FileFingerprint::from_path(src).unwrap(),
            in_frame: FrameRef {
                index: in_idx,
                ts: index.timestamp(in_idx).unwrap(),
            },
            out_frame: FrameRef {
                index: out_idx,
                ts: index.timestamp(out_idx).unwrap(),
            },
            out_exclusive: index.exclusive_end(out_idx).unwrap(),
        };
        let out = self.dir.join(out_name);
        let opts = ExportOptions {
            requested_mode: RequestedExportMode::Native,
            gif: GifSettings::default(),
            output_path: out.clone(),
            edit_list: false,
            hardware_decode: true,
        };
        let caps = CodecCapabilityTable::default();
        let encs = EncoderProfileTable::default();
        let plan = plan_export(&sel, index, Some(probe), &opts, &caps, &encs, &[]);
        assert_eq!(plan.mode, planned, "planned mode");
        let res = execute_export(
            &self.ffmpeg,
            &self.ffprobe,
            &sel,
            index,
            Some(probe),
            &opts,
            &caps,
            &encs,
            &[],
            None,
            &AtomicBool::new(false),
        )
        .expect("export");
        assert_eq!(
            res.actual_mode, expect,
            "unexpected fallback: {:?}",
            res.fallback_note
        );
        if planned == expect {
            assert!(
                res.fallback_note
                    .as_deref()
                    .is_none_or(|n| !n.starts_with("Fell back")),
                "no fallback expected: {:?}",
                res.fallback_note
            );
        }
        assert_eq!(res.frame_count, out_idx - in_idx + 1);
        out
    }

    fn probe_lines(&self, file: &Path, entries: &str, streams: &str) -> Vec<String> {
        let out = Command::new(&self.ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                streams,
                "-show_entries",
                entries,
                "-of",
                "csv=p=0",
            ])
            .arg(file)
            .output()
            .expect("ffprobe");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // VIDE_KEEP_TEST_FILES=1 keeps the fixtures for inspection.
        if std::env::var_os("VIDE_KEEP_TEST_FILES").is_some() {
            return;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Audit #3: smart render of a rotated phone clip produced 25 portrait / 60 sideways / 10
/// portrait frames and lost the rotation, and verification accepted it.
#[test]
fn smart_render_keeps_rotation_and_one_frame_size() {
    let env = Env::new("rot");
    let plain = env.h264_fixture("plain.mp4", &[]);
    let src = env.dir.join("rotated.mp4");
    env.ffmpeg(&[
        "-display_rotation",
        "90",
        "-i",
        plain.to_str().unwrap(),
        "-c",
        "copy",
        src.to_str().unwrap(),
    ]);
    let (probe, index) = env.analyse(&src);
    assert_eq!(probe.video.as_ref().unwrap().rotation.rem_euclid(360), 90);

    let out = env.export(&src, &probe, &index, 5, 99, "smart.mp4", ExportMode::Smart);

    let sizes: std::collections::BTreeSet<String> = env
        .probe_lines(&out, "frame=width,height", "v:0")
        .into_iter()
        .collect();
    assert_eq!(sizes.len(), 1, "mixed frame sizes: {sizes:?}");
    let out_probe = probe_media(&env.ffprobe, &out).unwrap();
    let v = out_probe.video.unwrap();
    assert_eq!(
        (v.width, v.height),
        (320, 180),
        "stored orientation must match the copied middle"
    );
    assert_eq!(
        v.rotation.rem_euclid(360),
        90,
        "display rotation must survive"
    );
}

/// Audit #6: full-range sources were re-encoded without their range flag.
#[test]
fn reencode_keeps_full_color_range() {
    let env = Env::new("range");
    let src = env.h264_fixture("pc.mp4", &["-color_range", "pc"]);
    let (probe, index) = env.analyse(&src);
    assert_eq!(
        probe.video.as_ref().unwrap().color_range.as_deref(),
        Some("pc")
    );
    // Inside one GOP -> full re-encode.
    let out = env.export(&src, &probe, &index, 42, 57, "full.mp4", ExportMode::Full);
    assert_eq!(
        env.probe_lines(&out, "stream=color_range", "v:0"),
        vec!["pc".to_string()]
    );
}

/// Audit #7: subtitle tracks were dropped by every export mode.
#[test]
fn exports_keep_subtitles() {
    let env = Env::new("subs");
    let srt = env.dir.join("s.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:05,000\nhello\n").unwrap();
    let base = env.h264_fixture("base.mp4", &[]);
    let src = env.dir.join("subs.mkv");
    env.ffmpeg(&[
        "-i",
        base.to_str().unwrap(),
        "-i",
        srt.to_str().unwrap(),
        "-map",
        "0",
        "-map",
        "1",
        "-c",
        "copy",
        "-c:s",
        "srt",
        src.to_str().unwrap(),
    ]);
    let (probe, index) = env.analyse(&src);
    assert_eq!(probe.subtitle_streams.len(), 1);

    let copy = env.export(&src, &probe, &index, 30, 89, "copy.mkv", ExportMode::Copy);
    assert_eq!(
        env.probe_lines(&copy, "stream=codec_name", "s"),
        vec!["subrip".to_string()]
    );
    let smart = env.export(
        &src,
        &probe,
        &index,
        17,
        104,
        "smart.mkv",
        ExportMode::Smart,
    );
    assert_eq!(
        env.probe_lines(&smart, "stream=codec_name", "s"),
        vec!["subrip".to_string()]
    );
}

/// Audit #8: verification only checked counts and duration. A clip that starts on the wrong
/// frame must now be rejected.
#[test]
fn verification_rejects_wrong_frames() {
    let env = Env::new("verify");
    let src = env.h264_fixture("src.mp4", &[]);
    let (probe, index) = env.analyse(&src);
    let out = env.export(&src, &probe, &index, 30, 89, "copy.mp4", ExportMode::Copy);

    // Re-plan the same export one GOP later: the file on disk no longer matches it.
    let sel = TrimSelection {
        source_path: src.clone(),
        fingerprint: FileFingerprint::from_path(&src).unwrap(),
        in_frame: FrameRef {
            index: 60,
            ts: index.timestamp(60).unwrap(),
        },
        out_frame: FrameRef {
            index: 119,
            ts: index.timestamp(119).unwrap(),
        },
        out_exclusive: index.exclusive_end(119).unwrap(),
    };
    let opts = ExportOptions {
        requested_mode: RequestedExportMode::Native,
        gif: GifSettings::default(),
        output_path: out.clone(),
        edit_list: false,
        hardware_decode: true,
    };
    let shifted = plan_export(
        &sel,
        &index,
        Some(&probe),
        &opts,
        &CodecCapabilityTable::default(),
        &EncoderProfileTable::default(),
        &[],
    );
    assert!(verify_export_frames(&env.ffmpeg, &env.ffprobe, &src, &out, &shifted).is_err());
}

/// MPEG-TS and Matroska seek by DTS: FFmpeg's CLI pulls `-ss` back 130 ms for them, so stream
/// copies used to start one GOP early (the old count/duration check could not see it). The TS
/// file also starts at 1.4 s, the case behind audit #2.
#[test]
fn ts_source_copy_and_smart_land_on_the_selected_frames() {
    let env = Env::new("ts");
    let mp4 = env.h264_fixture("src.mp4", &[]);
    let src = env.dir.join("src.ts");
    env.ffmpeg(&[
        "-i",
        mp4.to_str().unwrap(),
        "-c",
        "copy",
        src.to_str().unwrap(),
    ]);
    let (probe, index) = env.analyse(&src);
    assert!(
        probe.start_time_us.unwrap_or(0) > 0,
        "TS fixture should have a start offset"
    );
    assert!(probe.video.as_ref().unwrap().has_b_frames > 0);

    // execute_export's own frame check fails these if they land on the wrong frames.
    env.export(&src, &probe, &index, 30, 89, "copy.ts", ExportMode::Copy);
    env.export(&src, &probe, &index, 17, 104, "smart.ts", ExportMode::Smart);
    // Mid-GOP re-encode: TS seeks do not land on keyframes, so this decodes from the GOP start.
    env.export(&src, &probe, &index, 42, 57, "full.mp4", ExportMode::Full);
}

/// AMD's encoders put every decode time a few frames early and reorder nothing, so a copy can stop
/// after any frame. The subtitles send these files through FFmpeg.
#[test]
fn early_decode_times_are_no_reordering() {
    let env = Env::new("early");
    let srt = env.dir.join("s.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:05,000\nhello\n").unwrap();
    let base = env.h264_fixture("base.mp4", &["-bf", "0", "-bsf:v", "setts=dts=DTS-2"]);
    for (name, subtitles) in [("early.mp4", "mov_text"), ("early.mkv", "srt")] {
        let src = env.dir.join(name);
        env.ffmpeg(&[
            "-i",
            base.to_str().unwrap(),
            "-i",
            srt.to_str().unwrap(),
            "-map",
            "0",
            "-map",
            "1",
            "-c",
            "copy",
            "-c:s",
            subtitles,
            src.to_str().unwrap(),
        ]);
        let (probe, index) = env.analyse(&src);
        assert!(!index.has_reordering, "{name}");
        for (first, last, mode) in [(30, 77, ExportMode::Copy), (17, 98, ExportMode::Smart)] {
            let out = format!("{first}.{name}");
            env.export(&src, &probe, &index, first, last, &out, mode);
        }
    }
}

/// Intra-only codecs copy at any frame (audit #25), checked frame-exact by the verifier;
/// inter codecs from the table copy from a keyframe.
#[test]
fn intra_codecs_copy_at_any_frame() {
    let env = Env::new("intra");
    for (name, codec) in [
        ("mjpeg.mov", "mjpeg"),
        ("mjpeg.mkv", "mjpeg"),
        ("ffv1.mkv", "ffv1"),
    ] {
        let src = env.dir.join(name);
        env.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=3",
            "-c:v",
            codec,
            "-pix_fmt",
            if codec == "mjpeg" {
                "yuvj420p"
            } else {
                "yuv420p"
            },
            // FFV1 carries context state between frames unless every frame is a keyframe.
            "-g",
            "1",
            src.to_str().unwrap(),
        ]);
        let (probe, index) = env.analyse(&src);
        env.export(
            &src,
            &probe,
            &index,
            17,
            40,
            &format!("cut_{name}"),
            ExportMode::Copy,
        );
    }
    let src = env.dir.join("vp8.webm");
    env.ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=30:duration=3",
        "-c:v",
        "libvpx",
        "-g",
        "30",
        "-keyint_min",
        "30",
        "-b:v",
        "1M",
        src.to_str().unwrap(),
    ]);
    let (probe, index) = env.analyse(&src);
    env.export(
        &src,
        &probe,
        &index,
        30,
        59,
        "cut_vp8.webm",
        ExportMode::Copy,
    );
}

impl Env {
    /// Hash the complete decoded video planes, including chroma. Ignore timestamps because
    /// the exported clip starts at zero, and keep one hash per frame in presentation order.
    fn frame_hashes(&self, file: &Path) -> Vec<String> {
        let out = Command::new(&self.ffmpeg)
            .args(["-v", "error", "-xerror", "-i"])
            .arg(file)
            .args([
                "-map",
                "0:v:0",
                "-fps_mode",
                "passthrough",
                "-f",
                "framehash",
                "-",
            ])
            .output()
            .expect("hash decoded frames");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .map(|line| line.rsplit_once(',').unwrap().1.trim().to_owned())
            .collect()
    }

    /// Every frame of `output` decoded at 64x36 gray, against source frames `first..=last`.
    /// Returns the worst per-frame mean absolute difference (0–255).
    fn worst_frame_diff(&self, src: &Path, first: usize, last: usize, output: &Path) -> f64 {
        let decode = |file: &Path, select: Option<String>| -> Vec<u8> {
            let mut vf = String::new();
            if let Some(s) = select {
                vf.push_str(&s);
                vf.push(',');
            }
            vf.push_str("scale=64:36:flags=area,format=gray");
            let out = Command::new(&self.ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(file)
                .args([
                    "-map",
                    "0:v:0",
                    "-vf",
                    &vf,
                    "-fps_mode",
                    "passthrough",
                    "-f",
                    "rawvideo",
                    "-",
                ])
                .output()
                .expect("decode");
            out.stdout
        };
        let a = decode(src, Some(format!("select='between(n\\,{first}\\,{last})'")));
        let b = decode(output, None);
        let fsz = 64 * 36;
        assert_eq!(a.len() / fsz, last - first + 1, "source frames");
        assert_eq!(b.len() / fsz, last - first + 1, "output frames");
        a.chunks(fsz)
            .zip(b.chunks(fsz))
            .map(|(x, y)| {
                x.iter()
                    .zip(y)
                    .map(|(p, q)| (*p as f64 - *q as f64).abs())
                    .sum::<f64>()
                    / fsz as f64
            })
            .fold(0.0, f64::max)
    }
}

/// Open-GOP H.264 (keyframe flag on non-IDR I-frames) must not corrupt the copied middle of a
/// smart render (audit #24). Checks every frame, not only the ends.
#[test]
fn open_gop_smart_render_keeps_every_frame() {
    let env = Env::new("opengop");
    for ext in ["mkv", "ts", "mp4"] {
        let src = env.dir.join(format!("og.{ext}"));
        env.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=5",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-bf",
            "3",
            "-g",
            "30",
            "-keyint_min",
            "30",
            "-sc_threshold",
            "0",
            "-x264-params",
            "open_gop=1",
            src.to_str().unwrap(),
        ]);
        let (probe, index) = env.analyse(&src);
        // The planner can't see GOP structure; the executor detects the non-IDR keyframes and
        // encodes the clip fully instead of producing a corrupt smart render.
        let out = env.export_planned(
            &src,
            &probe,
            &index,
            17,
            104,
            &format!("og_cut.{ext}"),
            ExportMode::Smart,
            ExportMode::Full,
        );
        let worst = env.worst_frame_diff(&src, 17, 104, &out);
        assert!(
            worst < 3.0,
            "{ext}: a frame differs by {worst:.1}/255 on average"
        );
    }
}

/// Audit #22: with the edit-list option, an MP4/MOV cut that starts and ends inside GOPs is an
/// exact stream copy: every shown frame is the selected source frame, and nothing is re-encoded.
#[test]
fn edit_list_cut_is_exact_without_reencoding() {
    let env = Env::new("editlist");
    for ext in ["mp4", "mov"] {
        let src = env.h264_fixture(&format!("el.{ext}"), &[]);
        let (probe, index) = env.analyse(&src);
        let original = env.frame_hashes(&src);
        for (a, b) in [(17usize, 76usize), (45, 149), (0, 40), (31, 31)] {
            let (out, plan) =
                env.export_edit_list(&src, &index, &probe, a, b, &format!("el_{a}_{b}.{ext}"));
            assert!(
                plan.edit_list.is_some(),
                "{ext} {a}-{b}: edit-list plan expected"
            );
            assert_eq!(env.frame_hashes(&out), original[a..=b], "{ext} {a}-{b}");
            // The audio lines up with the shown video and ends with it.
            let v = env.probe_lines(&out, "stream=duration", "v:0");
            let au = env.probe_lines(&out, "stream=duration", "a:0");
            let (v, au): (f64, f64) = (v[0].parse().unwrap(), au[0].parse().unwrap());
            assert!(
                (v - (b - a + 1) as f64 / 30.0).abs() < 0.002,
                "{ext} {a}-{b}: video duration {v}"
            );
            assert!(
                (au - v).abs() < 0.03,
                "{ext} {a}-{b}: audio {au} vs video {v}"
            );
        }
    }
}

#[test]
fn custom_presets_enforce_budget_and_inclusive_bounds() {
    use media_core::{CustomSettings, Preset};
    let env = Env::new("custom");
    let src = env.h264_fixture("clip.mp4", &[]);
    let (probe, index) = env.analyse(&src);
    for (n, (preset, fps, start, end)) in [
        (Preset::High, 0, 37, 37),
        (Preset::Medium, 60, 9, 66),
        (Preset::Low, 24, 5, 81),
        (Preset::Target, 15, 3, 130),
        (Preset::Target, 0, 45, 89),
    ]
    .into_iter()
    .enumerate()
    {
        let selection = TrimSelection {
            source_path: src.clone(),
            fingerprint: FileFingerprint::from_path(&src).unwrap(),
            in_frame: FrameRef {
                index: start,
                ts: index.timestamp(start).unwrap(),
            },
            out_frame: FrameRef {
                index: end,
                ts: index.timestamp(end).unwrap(),
            },
            out_exclusive: index.exclusive_end(end).unwrap(),
        };
        let s = CustomSettings {
            preset,
            fps,
            resolution: if n == 2 { 120 } else { 720 },
            target_kb: 220,
            fast: false,
        };
        let opts = ExportOptions {
            requested_mode: RequestedExportMode::Custom(s),
            gif: Default::default(),
            output_path: env.dir.join(format!("out-{n}.mp4")),
            edit_list: false,
            hardware_decode: true,
        };
        let run = || {
            execute_export(
                &env.ffmpeg,
                &env.ffprobe,
                &selection,
                &index,
                Some(&probe),
                &opts,
                &Default::default(),
                &Default::default(),
                &[],
                None,
                &AtomicBool::new(false),
            )
        };
        let out = run().unwrap();
        assert!(run().is_err());
        if let Some(limit) = s.limit() {
            assert!(out.output_path.metadata().unwrap().len() <= limit);
        }
        let (info, frames) = env.analyse(&out.output_path);
        assert_eq!(info.audio_streams.len(), 1);
        let video = info.video.unwrap();
        assert_eq!(video.height, if n == 2 { 120 } else { 180 });
        assert_eq!(
            frames.len(),
            if fps == 0 || fps >= 30 {
                end - start + 1
            } else {
                (end - start) * fps as usize / 30 + 1
            }
        );
    }
}

/// Every preset on this machine's graphics card, and on one that isn't there.
#[test]
fn fast_custom_exports_hold_the_same_frames_and_fall_back_to_software() {
    use media_core::{CustomSettings, Preset};
    let env = Env::new("custom_fast");
    let src = env.h264_fixture("clip.mp4", &["-s", "1280x720"]);
    let (probe, index) = env.analyse(&src);
    let encoders = EncoderProfileTable::default();
    let found = ffmpeg_worker::detect_hardware_encoders(&env.ffmpeg, &encoders);
    let missing = ["h264_nvenc", "h264_qsv", "h264_amf"]
        .into_iter()
        .find(|e| !found.iter().any(|f| f.starts_with(e)))
        .unwrap();
    let mut runs = vec![(vec![missing.to_string()], true, Preset::Medium, 0)];
    if ffmpeg_worker::fast_encoder(&encoders, &found).is_some() {
        for preset in [Preset::High, Preset::Medium, Preset::Low, Preset::Target] {
            runs.push((found.clone(), false, preset, 0));
        }
        runs.push((found.clone(), false, Preset::Target, 15));
    } else {
        eprintln!("no graphics card encoder here");
    }
    let (start, end) = (9, 128);
    let selection = TrimSelection {
        source_path: src.clone(),
        fingerprint: FileFingerprint::from_path(&src).unwrap(),
        in_frame: FrameRef {
            index: start,
            ts: index.timestamp(start).unwrap(),
        },
        out_frame: FrameRef {
            index: end,
            ts: index.timestamp(end).unwrap(),
        },
        out_exclusive: index.exclusive_end(end).unwrap(),
    };
    for (n, (hardware, falls_back, preset, fps)) in runs.into_iter().enumerate() {
        let settings = CustomSettings {
            preset,
            fps,
            resolution: 0,
            target_kb: 1000,
            fast: true,
        };
        let opts = ExportOptions {
            requested_mode: RequestedExportMode::Custom(settings),
            gif: Default::default(),
            output_path: env.dir.join(format!("fast-{n}.mp4")),
            edit_list: false,
            hardware_decode: true,
        };
        let done = execute_export(
            &env.ffmpeg,
            &env.ffprobe,
            &selection,
            &index,
            Some(&probe),
            &opts,
            &Default::default(),
            &encoders,
            &hardware,
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            done.fallback_note.is_some(),
            falls_back,
            "{preset:?}: {:?}",
            done.fallback_note
        );
        let bytes = done.output_path.metadata().unwrap().len();
        eprintln!("{preset:?} at {fps} fps: {bytes} bytes");
        if let Some(limit) = settings.limit() {
            assert!(bytes <= limit && bytes > limit / 3, "{bytes} of {limit}");
        }
        let (info, frames) = env.analyse(&done.output_path);
        assert_eq!(info.video.unwrap().codec_name, "h264");
        assert_eq!(info.audio_streams.len(), 1);
        let all = end - start + 1;
        assert_eq!(frames.len(), if fps == 0 { all } else { all / 2 });
    }
}

/// A third of a second is no whole number of microseconds, which put some frames in the bucket
/// before theirs: two at one time, then a gap.
#[test]
fn halving_the_rate_leaves_frames_evenly_spaced() {
    let env = Env::new("custom_halved");
    let src = env.h264_fixture("clip.mp4", &["-r", "60"]);
    let (probe, index) = env.analyse(&src);
    let (start, end) = (7, 246);
    let selection = TrimSelection {
        source_path: src.clone(),
        fingerprint: FileFingerprint::from_path(&src).unwrap(),
        in_frame: FrameRef {
            index: start,
            ts: index.timestamp(start).unwrap(),
        },
        out_frame: FrameRef {
            index: end,
            ts: index.timestamp(end).unwrap(),
        },
        out_exclusive: index.exclusive_end(end).unwrap(),
    };
    let opts = ExportOptions {
        requested_mode: RequestedExportMode::Custom(media_core::CustomSettings {
            fps: 30,
            ..Default::default()
        }),
        gif: Default::default(),
        output_path: env.dir.join("halved.mp4"),
        edit_list: false,
        hardware_decode: true,
    };
    let done = execute_export(
        &env.ffmpeg,
        &env.ffprobe,
        &selection,
        &index,
        Some(&probe),
        &opts,
        &Default::default(),
        &Default::default(),
        &[],
        None,
        &AtomicBool::new(false),
    )
    .unwrap();
    let (_, frames) = env.analyse(&done.output_path);
    assert_eq!(frames.len(), 120);
    for i in 1..frames.len() {
        let us = |i| frames.timestamp(i).unwrap().to_micros();
        let gap = us(i) - us(i - 1);
        assert!((gap - 33_333).abs() < 200, "frame {i}: {gap} us");
    }
}

#[test]
fn custom_variable_rate_preserves_samples_and_rejects_impossible_limit() {
    use media_core::{CustomSettings, Preset};
    let env = Env::new("custom_vfr");
    let src = env.h264_fixture(
        "vfr.mp4",
        &[
            "-vf",
            "select='if(lt(t,2),1,not(mod(n,3)))'",
            "-fps_mode",
            "vfr",
            "-an",
        ],
    );
    let (probe, index) = env.analyse(&src);
    let (a, b) = (13, index.len() - 4);
    let selection = TrimSelection {
        source_path: src.clone(),
        fingerprint: FileFingerprint::from_path(&src).unwrap(),
        in_frame: FrameRef {
            index: a,
            ts: index.timestamp(a).unwrap(),
        },
        out_frame: FrameRef {
            index: b,
            ts: index.timestamp(b).unwrap(),
        },
        out_exclusive: index.exclusive_end(b).unwrap(),
    };
    for (fps, kb) in [(0, 500), (15, 500), (60, 500), (30, 1)] {
        let settings = CustomSettings {
            preset: Preset::Target,
            fps,
            resolution: 0,
            target_kb: kb,
            fast: false,
        };
        let opts = ExportOptions {
            requested_mode: RequestedExportMode::Custom(settings),
            output_path: env.dir.join(format!("sample-{fps}.mp4")),
            gif: Default::default(),
            edit_list: false,
            hardware_decode: true,
        };
        let result = execute_export(
            &env.ffmpeg,
            &env.ffprobe,
            &selection,
            &index,
            Some(&probe),
            &opts,
            &Default::default(),
            &Default::default(),
            &[],
            None,
            &AtomicBool::new(false),
        );
        if kb == 1 {
            assert!(matches!(
                result,
                Err(ffmpeg_worker::ExportError::TargetTooSmall)
            ));
            assert!(!opts.output_path.exists());
            continue;
        }
        let output = result.unwrap();
        assert!(output.output_path.metadata().unwrap().len() <= settings.limit().unwrap());
        let (_, frames) = env.analyse(&output.output_path);
        if fps == 15 {
            assert!(frames.len() < b - a + 1);
        } else {
            assert_eq!(frames.len(), b - a + 1);
        }
        assert!(
            frames
                .entries
                .windows(2)
                .all(|pair| pair[0].pts < pair[1].pts)
        );
        let duration = frames.exclusive_end(frames.len() - 1).unwrap().to_micros();
        assert!(
            (duration - selection.duration_us()).abs() < 105_000,
            "{fps}: {duration} us"
        );
    }
}

#[test]
fn cancel_during_verification_aborts_promptly_and_never_falls_back() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let env = Env::new("cancel_verify");
    let src = env.h264_fixture("src.mp4", &[]);
    let (probe, index) = env.analyse(&src);
    let sel = TrimSelection {
        source_path: src.clone(),
        fingerprint: FileFingerprint::from_path(&src).unwrap(),
        in_frame: FrameRef {
            index: 0,
            ts: index.timestamp(0).unwrap(),
        },
        out_frame: FrameRef {
            index: index.len() - 1,
            ts: index.timestamp(index.len() - 1).unwrap(),
        },
        out_exclusive: index.exclusive_end(index.len() - 1).unwrap(),
    };
    let out = env.dir.join("cancelled_copy.mp4");
    let opts = ExportOptions {
        requested_mode: RequestedExportMode::Native,
        gif: GifSettings::default(),
        output_path: out.clone(),
        edit_list: false,
        hardware_decode: true,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let (ptx, prx) = crossbeam_channel::bounded(64);
    let ffmpeg = env.ffmpeg.clone();
    let ffprobe = env.ffprobe.clone();
    let sel_c = sel.clone();
    let index_c = index.clone();
    let probe_c = probe.clone();
    let opts_c = opts.clone();

    let started = Instant::now();
    let handle = std::thread::spawn(move || {
        execute_export(
            &ffmpeg,
            &ffprobe,
            &sel_c,
            &index_c,
            Some(&probe_c),
            &opts_c,
            &CodecCapabilityTable::default(),
            &EncoderProfileTable::default(),
            &[],
            Some(&ptx),
            &cancel_worker,
        )
    });

    // Wait until ffmpeg finishes copying and enters the post-export verification phase
    // (where the badge used to sit at 99% and ignore cancellation), then cancel immediately.
    let mut saw_verifying = false;
    while let Ok(progress) = prx.recv_timeout(Duration::from_secs(15)) {
        if progress.stage.to_ascii_lowercase().contains("verifying") {
            saw_verifying = true;
            cancel.store(true, Ordering::Release);
            break;
        }
    }
    assert!(saw_verifying, "expected Verifying stage progress update");
    let cancel_at = Instant::now();
    let res = handle.join().expect("export worker did not panic");
    assert!(
        matches!(res, Err(ffmpeg_worker::ExportError::Cancelled)),
        "expected Cancelled, got {res:?}"
    );
    assert!(
        cancel_at.elapsed() < Duration::from_secs(20),
        "cancellation during verification took too long: {:?} (total {:?})",
        cancel_at.elapsed(),
        started.elapsed()
    );
    assert!(
        !out.exists(),
        "cancelled export must not publish the destination file"
    );
}

#[test]
fn cancelling_active_ffprobe_verification_kills_subprocess_mid_flight() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let env = Env::new("cancel_mid_verify");
    let src = env.h264_fixture("long.mp4", &[]);
    let (probe, index) = env.analyse(&src);
    // Cancel mid-way through an active edit-list export (which runs `ffprobe -count_frames`).
    let sel = TrimSelection {
        source_path: src.clone(),
        fingerprint: FileFingerprint::from_path(&src).unwrap(),
        in_frame: FrameRef {
            index: 15,
            ts: index.timestamp(15).unwrap(),
        },
        out_frame: FrameRef {
            index: index.len() - 1,
            ts: index.timestamp(index.len() - 1).unwrap(),
        },
        out_exclusive: index.exclusive_end(index.len() - 1).unwrap(),
    };
    let out = env.dir.join("cancelled_edit_list.mp4");
    let opts = ExportOptions {
        requested_mode: RequestedExportMode::Native,
        gif: GifSettings::default(),
        output_path: out.clone(),
        edit_list: true,
        hardware_decode: true,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let (ptx, prx) = crossbeam_channel::bounded(64);
    let ffmpeg = env.ffmpeg.clone();
    let ffprobe = env.ffprobe.clone();
    let sel_c = sel.clone();
    let index_c = index.clone();
    let probe_c = probe.clone();
    let opts_c = opts.clone();

    let handle = std::thread::spawn(move || {
        execute_export(
            &ffmpeg,
            &ffprobe,
            &sel_c,
            &index_c,
            Some(&probe_c),
            &opts_c,
            &CodecCapabilityTable::default(),
            &EncoderProfileTable::default(),
            &[],
            Some(&ptx),
            &cancel_worker,
        )
    });

    while let Ok(progress) = prx.recv_timeout(Duration::from_secs(30)) {
        if progress.stage.to_ascii_lowercase().contains("verifying") {
            cancel.store(true, Ordering::Release);
            break;
        }
    }
    let cancel_at = Instant::now();
    let res = handle.join().expect("export worker did not panic");
    assert!(
        matches!(res, Err(ffmpeg_worker::ExportError::Cancelled)),
        "expected Cancelled, got {res:?}"
    );
    assert!(
        cancel_at.elapsed() < Duration::from_secs(20),
        "edit-list verification cancel took {:?}",
        cancel_at.elapsed()
    );
    assert!(!out.exists());
}
