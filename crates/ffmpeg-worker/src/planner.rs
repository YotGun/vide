use crate::encoders::pick_encoder;
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, ExportPlan,
    ExportSegment, FrameIndex, MediaProbeInfo, PlanWarning, QualityPreset, RequestedExportMode,
    ResolutionCap, SegmentKind, StreamAction, StreamPlan, TrimSelection,
};
use std::path::{Path, PathBuf};

/// Compute `eps = min(1 ms, 10% of the shorter neighbouring frame interval)` in microseconds (Section 6.6).
pub fn compute_eps_us(index: &FrameIndex, in_idx: usize, out_idx: usize) -> i64 {
    let d1 = index.shorter_neighbor_interval_us(in_idx);
    let d2 = index.shorter_neighbor_interval_us(out_idx);
    let shorter = d1.min(d2).max(100);
    (shorter / 10).clamp(50, 1000)
}

/// Strip Windows verbatim `\\?\` prefix so paths always display cleanly.
pub fn clean_display_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Choose default output path `name (clip).ext` next to the source, never colliding with existing files.
pub fn default_clip_output_path(source: &Path, container_ext: &str) -> PathBuf {
    let clean_src = clean_display_path(source);
    let parent = clean_src.parent().unwrap_or_else(|| Path::new("."));
    let stem = clean_src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".to_string());
    let ext = container_ext.trim_start_matches('.');

    let first = parent.join(format!("{stem} (clip).{ext}"));
    if !first.exists() && first != clean_src {
        return first;
    }
    for n in 2..1000 {
        let candidate = parent.join(format!("{stem} (clip {n}).{ext}"));
        if !candidate.exists() && candidate != clean_src {
            return candidate;
        }
    }
    parent.join(format!("{stem} (clip_export).{ext}"))
}

pub fn pick_output_container(
    source_path: &Path,
    probe: Option<&MediaProbeInfo>,
    override_ext: Option<&str>,
) -> String {
    if let Some(ext) = override_ext
        && !ext.trim().is_empty()
    {
        return ext.trim().trim_start_matches('.').to_ascii_lowercase();
    }
    if let Some(ext) = source_path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if matches!(lower.as_str(), "mp4" | "m4v" | "mov" | "mkv" | "webm" | "ts") {
            return lower;
        }
    }
    if let Some(p) = probe
        && let Some(v) = &p.video
    {
        let c = v.codec_name.to_ascii_lowercase();
        if c == "h264" || c == "hevc" {
            return "mp4".to_string();
        }
        if c == "vp9" || c == "vp8" {
            return "webm".to_string();
        }
    }
    "mkv".to_string()
}

fn estimate_source_total_bps(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
) -> f64 {
    if let Some(br) = probe.and_then(|p| p.bit_rate)
        && br > 0
    {
        return br as f64;
    }
    let total_secs = probe
        .and_then(|p| p.duration_us)
        .unwrap_or_else(|| index.total_duration_us())
        .max(1) as f64
        / 1_000_000.0;
    if selection.fingerprint.size > 0 {
        return (selection.fingerprint.size as f64 * 8.0) / total_secs;
    }
    4_000_000.0
}

fn codec_compatible_with_container(codec: &str, container: &str) -> bool {
    match container {
        "webm" => matches!(codec, "vp9" | "vp8" | "av1"),
        "mov" => matches!(codec, "h264" | "hevc" | "prores"),
        "mp4" | "m4v" => matches!(codec, "h264" | "hevc" | "av1" | "mpeg4"),
        "mkv" => true,
        _ => true,
    }
}

/// Deterministic target video bitrate (kbps) for Native / High / Medium / Low presets:
/// - `Native` (when Full re-encode is required): targets ~1.05x the source video's actual bitrate
///   so CQP/CQ never bloats a 10 Mbps source into a 60 Mbps file!
/// - `High` / `Medium` / `Low`: scaled cleanly by output height, codec efficiency, and FPS.
fn target_video_bitrate_kbps(
    quality: QualityPreset,
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    resolution: ResolutionCap,
    target_fps: Option<u32>,
    target_codec: &str,
) -> Option<u32> {
    if quality == QualityPreset::Native {
        let src_total_bps = estimate_source_total_bps(selection, index, probe);
        let src_audio_bps = probe
            .and_then(|p| p.audio_streams.first())
            .and_then(|a| a.bit_rate)
            .unwrap_or(160_000) as f64;
        let has_audio = probe.is_none_or(|p| !p.audio_streams.is_empty());
        let src_video_bps =
            (src_total_bps - if has_audio { src_audio_bps } else { 0.0 }).max(500_000.0);
        let kbps = ((src_video_bps * 1.05) / 1000.0)
            .round()
            .clamp(800.0, 80_000.0) as u32;
        return Some(((kbps + 50) / 100) * 100);
    }

    let base_1080p_kbps: f64 = match quality {
        QualityPreset::Native => unreachable!(),
        QualityPreset::High => 16_000.0,
        QualityPreset::Medium => 8_000.0,
        QualityPreset::Low => 3_500.0,
    };

    let src_h = probe
        .and_then(|p| p.video.as_ref())
        .map(|v| v.height.max(1))
        .unwrap_or(1080);
    let eff_h = match resolution.max_height() {
        Some(cap) => src_h.min(cap),
        None => src_h,
    };
    let res_mult = if eff_h >= 2160 {
        2.0
    } else if eff_h >= 1440 {
        1.45
    } else if eff_h >= 1080 {
        1.0
    } else if eff_h >= 720 {
        0.55
    } else {
        0.30
    };

    let codec_mult = match target_codec {
        "av1" => 0.65,
        "hevc" | "vp9" => 0.75,
        _ => 1.0,
    };

    let eff_fps = target_fps.map(|f| f as f64).unwrap_or_else(|| {
        probe
            .and_then(|p| p.video.as_ref())
            .and_then(|v| v.avg_frame_rate.or(v.r_frame_rate))
            .map(|r| r.as_f64())
            .filter(|f| *f > 1.0 && *f < 480.0)
            .unwrap_or(60.0)
    });
    let fps_mult = if eff_fps <= 32.0 { 0.75 } else { 1.0 };

    let kbps = (base_1080p_kbps * res_mult * codec_mult * fps_mult)
        .round()
        .clamp(600.0, 60_000.0) as u32;
    // Round to clean 100 kbps increments
    Some(((kbps + 50) / 100) * 100)
}

#[allow(clippy::too_many_arguments)]
fn estimate_video_output_bytes(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    clip_secs: f64,
    mode: ExportMode,
    quality: QualityPreset,
    resolution: ResolutionCap,
    target_fps: Option<u32>,
    target_bitrate_kbps: Option<u32>,
    target_codec: &str,
    copy_audio: bool,
) -> u64 {
    let src_total_bps = estimate_source_total_bps(selection, index, probe);
    let src_audio_bps = probe
        .and_then(|p| p.audio_streams.first())
        .and_then(|a| a.bit_rate)
        .unwrap_or(160_000) as f64;
    let has_audio = probe.is_none_or(|p| !p.audio_streams.is_empty());

    let out_bps = match mode {
        ExportMode::Copy | ExportMode::Smart => src_total_bps,
        ExportMode::Full => {
            let video_bps = if let Some(kbps) = target_bitrate_kbps {
                (kbps as f64) * 1000.0
            } else {
                let src_video_bps = (src_total_bps - if has_audio { src_audio_bps } else { 0.0 })
                    .max(300_000.0);
                let src_h = probe
                    .and_then(|p| p.video.as_ref())
                    .map(|v| v.height.max(1))
                    .unwrap_or(1080) as f64;
                let res_scale = match resolution.max_height() {
                    Some(cap_h) if (cap_h as f64) < src_h => (cap_h as f64 / src_h).powf(1.75),
                    _ => 1.0,
                };
                let src_fps = probe
                    .and_then(|p| p.video.as_ref())
                    .and_then(|v| v.avg_frame_rate.or(v.r_frame_rate))
                    .map(|r| r.as_f64())
                    .filter(|f| *f > 1.0 && *f < 480.0)
                    .unwrap_or(60.0);
                let fps_scale = match target_fps {
                    Some(tf) if (tf as f64) < src_fps => (tf as f64 / src_fps).powf(0.55),
                    _ => 1.0,
                };
                let qual_mult = match quality {
                    QualityPreset::Native => 0.96,
                    QualityPreset::High => 0.62,
                    QualityPreset::Medium => 0.36,
                    QualityPreset::Low => 0.18,
                };
                let codec_mult = match target_codec {
                    "av1" => 0.58,
                    "hevc" => 0.72,
                    "vp9" => 0.74,
                    _ => 1.0,
                };
                (src_video_bps * res_scale * fps_scale * qual_mult * codec_mult).max(100_000.0)
            };
            let audio_bps = if !has_audio {
                0.0
            } else if copy_audio {
                src_audio_bps
            } else {
                match quality {
                    QualityPreset::Native => 256_000.0,
                    QualityPreset::High => 192_000.0,
                    QualityPreset::Medium => 160_000.0,
                    QualityPreset::Low => 128_000.0,
                }
            };
            video_bps + audio_bps
        }
        ExportMode::Gif => 0.0,
    };

    ((out_bps * clip_secs.max(0.05)) / 8.0).round().max(1024.0) as u64
}

fn estimate_gif_output_bytes(
    probe: Option<&MediaProbeInfo>,
    clip_secs: f64,
    gif: &media_core::GifSettings,
) -> u64 {
    let (src_w, src_h) = probe
        .and_then(|p| p.video.as_ref())
        .map(|v| (v.width.max(1) as f64, v.height.max(1) as f64))
        .unwrap_or((1280.0, 720.0));
    let out_w = match gif.max_width {
        Some(mw) => src_w.min(mw as f64),
        None => src_w,
    };
    let out_h = (out_w * (src_h / src_w)).max(1.0);
    let color_factor = match gif.max_colors {
        0..=64 => 0.56,
        65..=128 => 0.78,
        _ => 1.0,
    };
    let dither_factor = match gif.dither {
        media_core::GifDither::FloydSteinberg => 1.05,
        media_core::GifDither::Sierra24a => 1.0,
        media_core::GifDither::Bayer => 0.88,
        media_core::GifDither::None => 0.70,
    };
    // Empirical palettegen(stats_mode=diff) LZW compressed bytes per pixel per frame
    let bytes_per_px_frame = 0.24 * color_factor * dither_factor;
    let frames = (clip_secs * gif.fps as f64).max(1.0);
    (out_w * out_h * frames * bytes_per_px_frame)
        .round()
        .max(2048.0) as u64
}

/// Plan an export across the 3 simplified modes: Native, Custom, and GIF.
pub fn plan_export(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
) -> ExportPlan {
    plan_export_inner(
        selection,
        index,
        probe,
        options,
        capabilities,
        encoders,
        available_hw,
        false,
    )
}

/// Plan a guaranteed Full re-encode (used by executor's fallback when Copy/Smart verification fails).
pub fn plan_export_force_full(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
) -> ExportPlan {
    plan_export_inner(
        selection,
        index,
        probe,
        options,
        capabilities,
        encoders,
        available_hw,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_export_inner(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    options: &ExportOptions,
    capabilities: &CodecCapabilityTable,
    encoders: &EncoderProfileTable,
    available_hw: &[String],
    force_full: bool,
) -> ExportPlan {
    let in_idx = selection.in_frame.index.min(index.len().saturating_sub(1));
    let out_idx = selection
        .out_frame
        .index
        .clamp(in_idx, index.len().saturating_sub(1));

    let video_codec = probe
        .and_then(|p| p.video.as_ref())
        .map(|v| v.codec_name.clone())
        .unwrap_or_else(|| "h264".to_string());
    let cap = capabilities.lookup(&video_codec);
    let trust_kf = cap.is_some_and(|c| c.trust_keyframe_flag);
    let can_copy_codec = cap.is_some_and(|c| c.copy_trim);
    let can_smart_codec = cap.is_some_and(|c| c.smart_render);

    let eps = compute_eps_us(index, in_idx, out_idx);
    let pts_i = index.timestamp(in_idx).map(|t| t.to_micros()).unwrap_or(0);
    let pts_n = index
        .exclusive_end(out_idx)
        .map(|t| t.to_micros())
        .unwrap_or(pts_i);

    let mut warnings = Vec::new();
    if !index.reliable {
        warnings.push(PlanWarning {
            message: "Frame index is approximate; re-encoding for best cut accuracy.".into(),
        });
    }

    // Mode 3: Animated GIF
    if options.requested_mode == RequestedExportMode::Gif {
        let seek_us = (pts_i - eps).max(0);
        let end_adj = pts_n - eps;
        let dur_us = (end_adj - seek_us).max(1);
        let clip_secs = (pts_n - pts_i).max(0) as f64 / 1_000_000.0;
        let width_str = match options.gif.max_width {
            Some(w) => format!("{w}px"),
            None => "Original".into(),
        };
        let ui_label = format!(
            "GIF · {} fps · {} · {} colors ({clip_secs:.1} s)",
            options.gif.fps, width_str, options.gif.max_colors
        );
        if clip_secs > 20.0 {
            warnings.push(PlanWarning {
                message: "Long GIFs can produce large files — consider 480px or 12–15 fps.".into(),
            });
        }
        let est_bytes = estimate_gif_output_bytes(probe, clip_secs, &options.gif);
        return ExportPlan {
            mode: ExportMode::Gif,
            segments: vec![ExportSegment {
                kind: SegmentKind::Reencode,
                start_frame: in_idx,
                end_frame_exclusive: out_idx + 1,
                start_us: pts_i,
                end_us: pts_n,
                seek_us,
                duration_us: dur_us,
            }],
            streams: vec![StreamPlan {
                map_spec: "0:v:0".into(),
                kind: "video".into(),
                action: StreamAction::Reencode {
                    encoder: "gif (palette)".into(),
                },
            }],
            container: "gif".into(),
            video_encoder: Some("gif".into()),
            encoder_args: Vec::new(),
            quality: options.quality,
            resolution: ResolutionCap::Original,
            target_fps: Some(options.gif.fps),
            target_bitrate_kbps: None,
            gif: options.gif.clone(),
            expected_frame_count: ((clip_secs * options.gif.fps as f64).round() as usize).max(1),
            expected_duration_us: (pts_n - pts_i).max(0),
            reencoded_duration_us: (pts_n - pts_i).max(0),
            estimated_size_bytes: est_bytes,
            warnings,
            ui_label,
            probe: probe.cloned(),
        };
    }

    let mut container = match options.requested_mode {
        RequestedExportMode::Native => pick_output_container(&selection.source_path, probe, None),
        RequestedExportMode::Custom => pick_output_container(
            &selection.source_path,
            probe,
            options.container_override.as_deref(),
        ),
        RequestedExportMode::Gif => unreachable!(),
    };

    // Resolve target codec for Custom mode & guarantee container/codec compatibility
    let chosen_codec_name: String = if options.requested_mode == RequestedExportMode::Custom {
        if let Some(explicit) = options.codec_override.codec_name() {
            if !codec_compatible_with_container(explicit, &container) {
                container = match explicit {
                    "vp9" => "webm".to_string(),
                    "av1" => "mkv".to_string(),
                    _ => "mp4".to_string(),
                };
            }
            explicit.to_string()
        } else if container == "webm" {
            if video_codec == "av1" || video_codec == "vp9" {
                video_codec.clone()
            } else {
                "vp9".to_string()
            }
        } else {
            video_codec.clone()
        }
    } else {
        video_codec.clone()
    };

    let target_fps = if options.requested_mode == RequestedExportMode::Custom {
        options.fps.fps()
    } else {
        None
    };

    let build_full = |quality: QualityPreset,
                      resolution: ResolutionCap,
                      target_codec: &str,
                      is_native_fallback: bool|
     -> ExportPlan {
        let eff_fps = if is_native_fallback { None } else { target_fps };
        let eff_br = if is_native_fallback {
            target_video_bitrate_kbps(
                QualityPreset::Native,
                selection,
                index,
                probe,
                ResolutionCap::Original,
                None,
                target_codec,
            )
        } else {
            options.bitrate.kbps().or_else(|| {
                target_video_bitrate_kbps(
                    quality,
                    selection,
                    index,
                    probe,
                    resolution,
                    eff_fps,
                    target_codec,
                )
            })
        };
        let (enc, enc_args) = pick_encoder(
            encoders,
            target_codec,
            available_hw,
            quality,
            eff_br,
            false,
        );
        let seek_us = (pts_i - eps).max(0);
        let end_adj = pts_n - eps;
        let dur_us = (end_adj - seek_us).max(1);
        let clip_secs = (pts_n - pts_i).max(0) as f64 / 1_000_000.0;

        let mut streams = vec![StreamPlan {
            map_spec: "0:v:0".into(),
            kind: "video".into(),
            action: StreamAction::Reencode {
                encoder: enc.clone(),
            },
        }];
        if probe.is_none_or(|p| !p.audio_streams.is_empty()) {
            streams.push(StreamPlan {
                map_spec: "0:a?".into(),
                kind: "audio".into(),
                action: if options.copy_audio && container != "webm" {
                    StreamAction::Copy
                } else {
                    StreamAction::Reencode {
                        encoder: if container == "webm" { "libopus" } else { "aac" }.into(),
                    }
                },
            });
        }

        let ui_label = if is_native_fallback {
            format!("Native · Exact cut ({clip_secs:.1} s · {enc})")
        } else {
            format!(
                "Custom · {} · {} ({enc})",
                quality.label(),
                resolution.label()
            )
        };

        let expected_frames = match eff_fps {
            Some(fps) => ((clip_secs * fps as f64).round() as usize).max(1),
            None => (out_idx + 1).saturating_sub(in_idx),
        };

        let est_bytes = estimate_video_output_bytes(
            selection,
            index,
            probe,
            clip_secs,
            ExportMode::Full,
            quality,
            resolution,
            eff_fps,
            eff_br,
            target_codec,
            options.copy_audio,
        );
        ExportPlan {
            mode: ExportMode::Full,
            segments: vec![ExportSegment {
                kind: SegmentKind::Reencode,
                start_frame: in_idx,
                end_frame_exclusive: out_idx + 1,
                start_us: pts_i,
                end_us: pts_n,
                seek_us,
                duration_us: dur_us,
            }],
            streams,
            container: container.clone(),
            video_encoder: Some(enc),
            encoder_args: enc_args,
            quality,
            resolution,
            target_fps: eff_fps,
            target_bitrate_kbps: eff_br,
            gif: options.gif.clone(),
            expected_frame_count: expected_frames,
            expected_duration_us: (pts_n - pts_i).max(0),
            reencoded_duration_us: (pts_n - pts_i).max(0),
            estimated_size_bytes: est_bytes,
            warnings: warnings.clone(),
            ui_label,
            probe: probe.cloned(),
        }
    };

    // Custom mode with non-Native quality, scaling, FPS override, or codec transcode -> direct Full encode
    let custom_can_lossless_remux = !force_full
        && options.requested_mode == RequestedExportMode::Custom
        && options.quality == QualityPreset::Native
        && options.resolution == ResolutionCap::Original
        && target_fps.is_none()
        && options.bitrate.kbps().is_none()
        && chosen_codec_name == video_codec
        && codec_compatible_with_container(&video_codec, &container);

    if force_full || (options.requested_mode == RequestedExportMode::Custom && !custom_can_lossless_remux) {
        return build_full(options.quality, options.resolution, &chosen_codec_name, force_full);
    }

    // Native (or Custom Native lossless remux into compatible container): Copy -> Smart -> Native Full
    let copy_eligible = index.reliable
        && can_copy_codec
        && index.is_copy_eligible_start(in_idx, trust_kf)
        && index.is_copy_eligible_end(out_idx);

    if copy_eligible {
        let seek_us = if in_idx == 0 { pts_i } else { pts_i + eps };
        let end_adj = pts_n - eps;
        let dur_us = (end_adj - seek_us).max(1);

        let mut streams = vec![StreamPlan {
            map_spec: "0:v:0".into(),
            kind: "video".into(),
            action: StreamAction::Copy,
        }];
        if probe.is_none_or(|p| !p.audio_streams.is_empty()) {
            streams.push(StreamPlan {
                map_spec: "0:a?".into(),
                kind: "audio".into(),
                action: StreamAction::Copy,
            });
        }

        let clip_secs = (pts_n - pts_i).max(0) as f64 / 1_000_000.0;
        let est_bytes = estimate_video_output_bytes(
            selection,
            index,
            probe,
            clip_secs,
            ExportMode::Copy,
            QualityPreset::Native,
            ResolutionCap::Original,
            None,
            None,
            &video_codec,
            true,
        );
        return ExportPlan {
            mode: ExportMode::Copy,
            segments: vec![ExportSegment {
                kind: SegmentKind::Copy,
                start_frame: in_idx,
                end_frame_exclusive: out_idx + 1,
                start_us: pts_i,
                end_us: pts_n,
                seek_us,
                duration_us: dur_us,
            }],
            streams,
            container,
            video_encoder: None,
            encoder_args: Vec::new(),
            quality: QualityPreset::Native,
            resolution: ResolutionCap::Original,
            target_fps: None,
            target_bitrate_kbps: None,
            gif: options.gif.clone(),
            expected_frame_count: (out_idx + 1).saturating_sub(in_idx),
            expected_duration_us: (pts_n - pts_i).max(0),
            reencoded_duration_us: 0,
            estimated_size_bytes: est_bytes,
            warnings,
            ui_label: "Native · Lossless stream copy".into(),
            probe: probe.cloned(),
        };
    }

    // Try Smart Render (re-encode partial ends only, copy middle GOPs untouched)
    if index.reliable
        && can_smart_codec
        && let Some(k1) = index.first_keyframe_at_or_after(in_idx)
    {
        let out_excl = out_idx + 1;
        let k2_opt = if out_excl >= index.len() {
            Some(index.len())
        } else {
            index.last_keyframe_at_or_before(out_excl).filter(|&c| c <= out_excl)
        };

        if let Some(k2) = k2_opt
            && k2 > k1
            && (k2 - k1) >= 10
        {
            let mut segments = Vec::new();
            let mut reencoded_us = 0i64;

            if k1 > in_idx
                && let Some(head_end) = index.timestamp(k1)
            {
                let head_end_us = head_end.to_micros();
                let s = (pts_i - eps).max(0);
                let e = head_end_us - eps;
                reencoded_us += (head_end_us - pts_i).max(0);
                segments.push(ExportSegment {
                    kind: SegmentKind::Reencode,
                    start_frame: in_idx,
                    end_frame_exclusive: k1,
                    start_us: pts_i,
                    end_us: head_end_us,
                    seek_us: s,
                    duration_us: (e - s).max(1),
                });
            }

            if let Some(mid_start) = index.timestamp(k1) {
                let mid_start_us = mid_start.to_micros();
                let mid_end_us = if k2 >= index.len() {
                    pts_n
                } else {
                    index.timestamp(k2).map(|t| t.to_micros()).unwrap_or(pts_n)
                };
                let mid_s = if k1 == 0 {
                    mid_start_us
                } else {
                    mid_start_us + eps
                };
                let mid_e = mid_end_us - eps;
                segments.push(ExportSegment {
                    kind: SegmentKind::Copy,
                    start_frame: k1,
                    end_frame_exclusive: k2,
                    start_us: mid_start_us,
                    end_us: mid_end_us,
                    seek_us: mid_s,
                    duration_us: (mid_e - mid_s).max(1),
                });
            }

            if k2 < out_excl
                && let Some(tail_start) = index.timestamp(k2)
            {
                let tail_start_us = tail_start.to_micros();
                let s = (tail_start_us - eps).max(0);
                let e = pts_n - eps;
                reencoded_us += (pts_n - tail_start_us).max(0);
                segments.push(ExportSegment {
                    kind: SegmentKind::Reencode,
                    start_frame: k2,
                    end_frame_exclusive: out_excl,
                    start_us: tail_start_us,
                    end_us: pts_n,
                    seek_us: s,
                    duration_us: (e - s).max(1),
                });
            }

            let (enc, enc_args) = pick_encoder(
                encoders,
                &video_codec,
                available_hw,
                QualityPreset::Native,
                None,
                true,
            );
            let reenc_secs = reencoded_us as f64 / 1_000_000.0;
            let mut streams = vec![StreamPlan {
                map_spec: "0:v:0".into(),
                kind: "video".into(),
                action: StreamAction::Reencode {
                    encoder: format!("smart ({enc} + copy)"),
                },
            }];
            if probe.is_none_or(|p| !p.audio_streams.is_empty()) {
                streams.push(StreamPlan {
                    map_spec: "0:a?".into(),
                    kind: "audio".into(),
                    action: if container != "webm" {
                        StreamAction::Copy
                    } else {
                        StreamAction::Reencode {
                            encoder: "libopus".into(),
                        }
                    },
                });
            }

            let clip_secs = (pts_n - pts_i).max(0) as f64 / 1_000_000.0;
            let est_bytes = estimate_video_output_bytes(
                selection,
                index,
                probe,
                clip_secs,
                ExportMode::Smart,
                QualityPreset::Native,
                ResolutionCap::Original,
                None,
                None,
                &video_codec,
                true,
            );
            return ExportPlan {
                mode: ExportMode::Smart,
                segments,
                streams,
                container,
                video_encoder: Some(enc),
                encoder_args: enc_args,
                quality: QualityPreset::Native,
                resolution: ResolutionCap::Original,
                target_fps: None,
                target_bitrate_kbps: None,
                gif: options.gif.clone(),
                expected_frame_count: out_excl - in_idx,
                expected_duration_us: (pts_n - pts_i).max(0),
                reencoded_duration_us: reencoded_us,
                estimated_size_bytes: est_bytes,
                warnings,
                ui_label: format!("Native · Smart render (~{reenc_secs:.1} s ends)"),
                probe: probe.cloned(),
            };
        }
    }

    // Native fallback when cut is inside a single GOP or codec isn't smart-render enabled
    build_full(
        QualityPreset::Native,
        ResolutionCap::Original,
        &chosen_codec_name,
        options.requested_mode == RequestedExportMode::Native,
    )
}
