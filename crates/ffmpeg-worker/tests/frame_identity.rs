use ffmpeg_worker::{discover_tools, execute_export, plan_export, verify_frame_identity};
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, FileFingerprint,
    FrameRef, GifDither, GifSettings, QualityPreset, RequestedExportMode, ResolutionCap,
    TrimSelection, VideoCodecChoice,
};
use media_index::{build_frame_index, probe_media};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn generate_testsrc2_fixture(ffmpeg: &Path, out: &Path) {
    let status = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-y",
            "-v",
            "error",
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
        ])
        .arg(out)
        .status()
        .expect("failed to run ffmpeg fixture generator");
    assert!(status.success(), "fixture generation failed");
}

fn make_selection(
    path: &Path,
    index: &media_core::FrameIndex,
    in_idx: usize,
    out_idx: usize,
) -> TrimSelection {
    TrimSelection {
        source_path: path.to_path_buf(),
        fingerprint: FileFingerprint::from_path(path).unwrap(),
        in_frame: FrameRef {
            index: in_idx,
            ts: index.timestamp(in_idx).unwrap(),
        },
        out_frame: FrameRef {
            index: out_idx,
            ts: index.timestamp(out_idx).unwrap(),
        },
        out_exclusive: index.exclusive_end(out_idx).unwrap(),
    }
}

fn base_options(mode: RequestedExportMode, out: PathBuf) -> ExportOptions {
    ExportOptions {
        requested_mode: mode,
        quality: QualityPreset::High,
        codec_override: VideoCodecChoice::Auto,
        resolution: ResolutionCap::Original,
        fps: media_core::FpsChoice::Source,
        bitrate: media_core::BitrateChoice::Auto,
        container_override: None,
        copy_audio: false,
        gif: GifSettings::default(),
        output_path: out,
    }
}

#[test]
fn frame_identity_round_trip_native_custom_and_gif() {
    let tools = discover_tools();
    let ffmpeg = tools
        .ffmpeg
        .expect("ffmpeg binary must be present in runtime/ or PATH");
    let ffprobe = tools
        .ffprobe
        .expect("ffprobe binary must be present in runtime/ or PATH");

    let tmp_dir = std::env::temp_dir().join(format!(
        "vide_frame_identity_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let src = tmp_dir.join("fixture_h264_gop30.mp4");
    generate_testsrc2_fixture(&ffmpeg, &src);

    let cancel = AtomicBool::new(false);
    let probe = probe_media(&ffprobe, &src).expect("probe_media failed");
    let index = build_frame_index(&ffprobe, &src, &cancel).expect("build_frame_index failed");
    assert!(index.reliable);
    assert_eq!(index.len(), 150);

    let caps = CodecCapabilityTable::default();
    let encs = EncoderProfileTable::default();
    let hw: Vec<String> = Vec::new();

    // 1. Native -> Lossless Copy on keyframe-aligned [30, 89]
    let sel_copy = make_selection(&src, &index, 30, 89);
    let out_copy = tmp_dir.join("out_copy.mp4");
    let opts_copy = base_options(RequestedExportMode::Native, out_copy.clone());
    let plan_copy = plan_export(&sel_copy, &index, Some(&probe), &opts_copy, &caps, &encs, &hw);
    assert_eq!(plan_copy.mode, ExportMode::Copy);
    let res_copy = execute_export(
        &ffmpeg,
        &ffprobe,
        &sel_copy,
        &index,
        Some(&probe),
        &opts_copy,
        &caps,
        &encs,
        &hw,
        None,
        &cancel,
    )
    .expect("copy export failed");
    assert_eq!(res_copy.frame_count, 60);
    let rep_copy = verify_frame_identity(&ffmpeg, &ffprobe, &src, &out_copy, &index, 30, 89)
        .expect("verify copy failed");
    assert!(rep_copy.passed, "Copy frame identity failed: {rep_copy:?}");

    // 2. Native -> Smart Render on non-keyframe cut spanning middle GOP [17, 104]
    let sel_smart = make_selection(&src, &index, 17, 104);
    let out_smart = tmp_dir.join("out_smart.mp4");
    let opts_smart = base_options(RequestedExportMode::Native, out_smart.clone());
    let plan_smart = plan_export(&sel_smart, &index, Some(&probe), &opts_smart, &caps, &encs, &hw);
    assert_eq!(plan_smart.mode, ExportMode::Smart);
    let res_smart = execute_export(
        &ffmpeg,
        &ffprobe,
        &sel_smart,
        &index,
        Some(&probe),
        &opts_smart,
        &caps,
        &encs,
        &hw,
        None,
        &cancel,
    )
    .expect("smart export failed");
    assert_eq!(res_smart.frame_count, 88);
    let rep_smart = verify_frame_identity(&ffmpeg, &ffprobe, &src, &out_smart, &index, 17, 104)
        .expect("verify smart failed");
    assert!(rep_smart.passed, "Smart frame identity failed: {rep_smart:?}");

    // 3. Custom mode (Medium preset, exact frame count) on [42, 57]
    let sel_custom = make_selection(&src, &index, 42, 57);
    let out_custom = tmp_dir.join("out_custom.mp4");
    let mut opts_custom = base_options(RequestedExportMode::Custom, out_custom.clone());
    opts_custom.quality = QualityPreset::Medium;
    let plan_custom =
        plan_export(&sel_custom, &index, Some(&probe), &opts_custom, &caps, &encs, &hw);
    assert_eq!(plan_custom.mode, ExportMode::Full);
    let res_custom = execute_export(
        &ffmpeg,
        &ffprobe,
        &sel_custom,
        &index,
        Some(&probe),
        &opts_custom,
        &caps,
        &encs,
        &hw,
        None,
        &cancel,
    )
    .expect("custom export failed");
    assert_eq!(res_custom.frame_count, 16);
    let rep_custom = verify_frame_identity(&ffmpeg, &ffprobe, &src, &out_custom, &index, 42, 57)
        .expect("verify custom failed");
    assert!(rep_custom.passed, "Custom frame identity failed: {rep_custom:?}");

    // 4. GIF mode with custom settings (15 fps, 240px width, 128 colors, Bayer dither) on [30, 59] (1.0s)
    let sel_gif = make_selection(&src, &index, 30, 59);
    let out_gif = tmp_dir.join("out_clip.gif");
    let mut opts_gif = base_options(RequestedExportMode::Gif, out_gif.clone());
    opts_gif.gif = GifSettings {
        fps: 15,
        max_width: Some(240),
        max_colors: 128,
        dither: GifDither::Bayer,
        loop_forever: true,
    };
    let plan_gif = plan_export(&sel_gif, &index, Some(&probe), &opts_gif, &caps, &encs, &hw);
    assert_eq!(plan_gif.mode, ExportMode::Gif);
    assert_eq!(plan_gif.container, "gif");
    let res_gif = execute_export(
        &ffmpeg,
        &ffprobe,
        &sel_gif,
        &index,
        Some(&probe),
        &opts_gif,
        &caps,
        &encs,
        &hw,
        None,
        &cancel,
    )
    .expect("gif export failed");
    assert_eq!(res_gif.actual_mode, ExportMode::Gif);
    let bytes = std::fs::read(&out_gif).expect("read exported gif");
    assert!(bytes.starts_with(b"GIF89a"), "exported file must have GIF89a header");
    assert!(bytes.len() > 1000, "exported gif should have real image frames");

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
