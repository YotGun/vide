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
        if matches!(
            lower.as_str(),
            "mp4" | "m4v" | "mov" | "mkv" | "webm" | "ts"
        ) {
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

fn source_duration_us(index: &FrameIndex, probe: Option<&MediaProbeInfo>) -> i64 {
    probe
        .and_then(|p| p.duration_us)
        .unwrap_or_else(|| index.total_duration_us())
        .max(1)
}

/// Whole-file average bits/sec from the file size, which is the true average.
/// Container `bit_rate` tags are only a fallback: recorders often store a nominal or peak value.
fn whole_file_average_bps(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
) -> f64 {
    let total_secs = source_duration_us(index, probe) as f64 / 1_000_000.0;
    if selection.fingerprint.size > 0 && total_secs > 0.05 {
        return (selection.fingerprint.size as f64 * 8.0) / total_secs;
    }
    if let Some(br) = probe.and_then(|p| p.bit_rate)
        && br > 0
    {
        return br as f64;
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

fn has_audio(probe: Option<&MediaProbeInfo>) -> bool {
    probe.is_none_or(|p| !p.audio_streams.is_empty())
}

fn source_audio_bps(probe: Option<&MediaProbeInfo>) -> f64 {
    probe
        .and_then(|p| p.audio_streams.first())
        .and_then(|a| a.bit_rate)
        .unwrap_or(160_000) as f64
}

fn audio_bytes_for(
    clip_secs: f64,
    probe: Option<&MediaProbeInfo>,
    copy_audio: bool,
    quality: QualityPreset,
) -> f64 {
    if !has_audio(probe) {
        return 0.0;
    }
    let bps = if copy_audio {
        source_audio_bps(probe)
    } else {
        match quality {
            QualityPreset::Native => 256_000.0,
            QualityPreset::High => 192_000.0,
            QualityPreset::Medium => 160_000.0,
            QualityPreset::Low => 128_000.0,
        }
    };
    bps * clip_secs.max(0.0) / 8.0
}

/// Mux overhead on top of elementary video + audio bytes.
fn muxed_size(video_bytes: f64, audio_bytes: f64) -> u64 {
    ((video_bytes.max(0.0) + audio_bytes.max(0.0)) * 1.02 + 2048.0)
        .round()
        .max(1024.0) as u64
}

fn file_proportion_bytes(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    clip_secs: f64,
) -> u64 {
    let total_secs = source_duration_us(index, probe) as f64 / 1_000_000.0;
    if selection.fingerprint.size > 0 && total_secs > 0.0 {
        return ((selection.fingerprint.size as f64) * (clip_secs.max(0.05) / total_secs))
            .round()
            .max(1024.0) as u64;
    }
    let bps = probe
        .and_then(|p| p.bit_rate)
        .filter(|b| *b > 0)
        .unwrap_or(4_000_000) as f64;
    muxed_size(bps * clip_secs.max(0.05) / 8.0, 0.0)
}

fn average_slice_video_bytes(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    clip_secs: f64,
) -> f64 {
    let total = whole_file_average_bps(selection, index, probe);
    let audio = if has_audio(probe) {
        source_audio_bps(probe)
    } else {
        0.0
    };
    ((total - audio).max(200_000.0)) * clip_secs.max(0.05) / 8.0
}

/// How large a constant-quality re-encode tends to be relative to the source
/// packets of the same frames. Native (CRF 15 / CQ 16 / QVBR 46) stays near the
/// source slice; lower presets compress it.
fn quality_size_factor(quality: QualityPreset) -> f64 {
    match quality {
        QualityPreset::Native => 1.08,
        QualityPreset::High => 0.78,
        QualityPreset::Medium => 0.46,
        QualityPreset::Low => 0.26,
    }
}

fn codec_efficiency(codec: &str) -> f64 {
    match codec {
        "av1" => 0.58,
        "hevc" | "h265" => 0.72,
        "vp9" => 0.75,
        _ => 1.0,
    }
}

fn resolution_size_factor(probe: Option<&MediaProbeInfo>, resolution: ResolutionCap) -> f64 {
    let Some(v) = probe.and_then(|p| p.video.as_ref()) else {
        return 1.0;
    };
    let src_h = v.height.max(1) as f64;
    let src_w = v.width.max(1) as f64;
    let Some(cap) = resolution.max_height() else {
        return 1.0;
    };
    if (cap as f64) >= src_h {
        return 1.0;
    }
    let scale = cap as f64 / src_h;
    let src_px = src_w * src_h;
    let out_px = (src_w * scale) * (cap as f64);
    (out_px / src_px).powf(0.75).clamp(0.05, 1.0)
}

fn fps_size_factor(probe: Option<&MediaProbeInfo>, target_fps: Option<u32>) -> f64 {
    let Some(tf) = target_fps else {
        return 1.0;
    };
    let src = probe
        .and_then(|p| p.video.as_ref())
        .and_then(|v| v.avg_frame_rate.or(v.r_frame_rate))
        .map(|r| r.as_f64())
        .filter(|f| *f > 1.0 && *f < 480.0)
        .unwrap_or(tf as f64);
    if (tf as f64) >= src - 0.5 {
        return 1.0;
    }
    (tf as f64 / src).powf(0.60).clamp(0.15, 1.0)
}

/// Smart-render video bytes: copied GOPs at their real packet size, re-encoded
/// ends at ~the source size of those same frames (CRF 15 is near the recording).
fn smart_video_bytes(index: &FrameIndex, segments: &[ExportSegment]) -> Option<f64> {
    let mut total = 0.0;
    for seg in segments {
        let bytes = index.packet_bytes(seg.start_frame, seg.end_frame_exclusive)? as f64;
        let mult = if seg.kind == SegmentKind::Reencode {
            1.08
        } else {
            1.0
        };
        total += bytes * mult;
    }
    Some(total)
}

#[allow(clippy::too_many_arguments)]
fn estimate_export_bytes(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    clip_secs: f64,
    segments: &[ExportSegment],
    mode: ExportMode,
    quality: QualityPreset,
    resolution: ResolutionCap,
    target_fps: Option<u32>,
    target_bitrate_kbps: Option<u32>,
    source_codec: &str,
    target_codec: &str,
    copy_audio: bool,
) -> u64 {
    let audio = audio_bytes_for(clip_secs, probe, copy_audio, quality);
    let start = segments.first().map(|s| s.start_frame).unwrap_or(0);
    let end = segments
        .last()
        .map(|s| s.end_frame_exclusive)
        .unwrap_or(start);

    if mode == ExportMode::Full
        && let Some(kbps) = target_bitrate_kbps
    {
        let video = (kbps as f64) * 1000.0 * clip_secs.max(0.05) / 8.0;
        return muxed_size(video, audio);
    }

    if mode == ExportMode::Copy {
        if let Some(video) = index.packet_bytes(start, end) {
            return muxed_size(video as f64, audio);
        }
        return file_proportion_bytes(selection, index, probe, clip_secs);
    }

    if mode == ExportMode::Smart {
        if let Some(video) = smart_video_bytes(index, segments) {
            return muxed_size(video, audio);
        }
        return file_proportion_bytes(selection, index, probe, clip_secs);
    }

    let base = index
        .packet_bytes(start, end)
        .map(|b| b as f64)
        .unwrap_or_else(|| average_slice_video_bytes(selection, index, probe, clip_secs));
    let video = base
        * quality_size_factor(quality)
        * (codec_efficiency(target_codec) / codec_efficiency(source_codec))
        * resolution_size_factor(probe, resolution)
        * fps_size_factor(probe, target_fps);
    muxed_size(video, audio)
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
        // Auto (and every Native fallback) is constant quality. A numbered
        // bitrate choice is the only path that still targets a rate.
        let eff_br = if is_native_fallback {
            None
        } else {
            options.bitrate.kbps()
        };
        let (enc, enc_args) =
            pick_encoder(encoders, target_codec, available_hw, quality, eff_br, false);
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
                        encoder: if container == "webm" {
                            "libopus"
                        } else {
                            "aac"
                        }
                        .into(),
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

        let segments = vec![ExportSegment {
            kind: SegmentKind::Reencode,
            start_frame: in_idx,
            end_frame_exclusive: out_idx + 1,
            start_us: pts_i,
            end_us: pts_n,
            seek_us,
            duration_us: dur_us,
        }];
        let est_bytes = estimate_export_bytes(
            selection,
            index,
            probe,
            clip_secs,
            &segments,
            ExportMode::Full,
            quality,
            resolution,
            eff_fps,
            eff_br,
            &video_codec,
            target_codec,
            options.copy_audio && container != "webm",
        );
        ExportPlan {
            mode: ExportMode::Full,
            segments,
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

    if force_full
        || (options.requested_mode == RequestedExportMode::Custom && !custom_can_lossless_remux)
    {
        return build_full(
            options.quality,
            options.resolution,
            &chosen_codec_name,
            force_full,
        );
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
        let segments = vec![ExportSegment {
            kind: SegmentKind::Copy,
            start_frame: in_idx,
            end_frame_exclusive: out_idx + 1,
            start_us: pts_i,
            end_us: pts_n,
            seek_us,
            duration_us: dur_us,
        }];
        let est_bytes = estimate_export_bytes(
            selection,
            index,
            probe,
            clip_secs,
            &segments,
            ExportMode::Copy,
            QualityPreset::Native,
            ResolutionCap::Original,
            None,
            None,
            &video_codec,
            &video_codec,
            true,
        );
        return ExportPlan {
            mode: ExportMode::Copy,
            segments,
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
            index
                .last_keyframe_at_or_before(out_excl)
                .filter(|&c| c <= out_excl)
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
            let est_bytes = estimate_export_bytes(
                selection,
                index,
                probe,
                clip_secs,
                &segments,
                ExportMode::Smart,
                QualityPreset::Native,
                ResolutionCap::Original,
                None,
                None,
                &video_codec,
                &video_codec,
                container != "webm",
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

#[cfg(test)]
mod tests {
    use super::*;
    use media_core::{
        BitrateChoice, CodecCapabilityTable, EncoderProfileTable, ExportOptions, FileFingerprint,
        FpsChoice, FrameEntry, FrameRef, GifSettings, MediaProbeInfo, Rational, TrimSelection,
        VideoCodecChoice, VideoStreamInfo,
    };
    use std::path::PathBuf;

    fn sizes_30() -> Vec<u32> {
        (0..30)
            .map(|i| if (10..20).contains(&i) { 20_000 } else { 1_000 })
            .collect()
    }

    fn index_from(
        sizes: &[u32],
        keyframe: impl Fn(usize) -> bool,
        reorder: bool,
        reliable: bool,
    ) -> FrameIndex {
        let tb = Rational::new(1, 30).unwrap();
        FrameIndex {
            time_base: tb,
            start_time: Some(0),
            entries: sizes
                .iter()
                .enumerate()
                .map(|(i, size)| FrameEntry {
                    pts: i as i64,
                    duration: Some(1),
                    keyframe: keyframe(i),
                    size: *size,
                })
                .collect(),
            has_reordering: reorder,
            reliable,
            version: 2,
        }
    }

    fn probe() -> MediaProbeInfo {
        let tb = Rational::new(1, 30).unwrap();
        MediaProbeInfo {
            format_name: "mp4".into(),
            duration_us: Some(1_000_000),
            start_time_us: Some(0),
            bit_rate: Some(50_000_000 * 8),
            video: Some(VideoStreamInfo {
                index: 0,
                codec_name: "h264".into(),
                profile: Some("High".into()),
                level: Some(40),
                width: 1920,
                height: 1080,
                pix_fmt: Some("yuv420p".into()),
                sample_aspect_ratio: None,
                color_primaries: None,
                color_transfer: None,
                color_space: None,
                color_range: None,
                avg_frame_rate: Some(tb),
                r_frame_rate: Some(tb),
                time_base: tb,
                start_time: Some(0),
                bit_rate: None,
                rotation: 0,
            }),
            audio_streams: Vec::new(),
            subtitle_streams: Vec::new(),
            is_vfr: false,
        }
    }

    fn selection(index: &FrameIndex, start: usize, end_inclusive: usize) -> TrimSelection {
        TrimSelection {
            source_path: PathBuf::from("clip.mp4"),
            fingerprint: FileFingerprint {
                size: 50_000_000,
                modified_unix_secs: 1,
            },
            in_frame: FrameRef {
                index: start,
                ts: index.timestamp(start).unwrap(),
            },
            out_frame: FrameRef {
                index: end_inclusive,
                ts: index.timestamp(end_inclusive).unwrap(),
            },
            out_exclusive: index.exclusive_end(end_inclusive).unwrap(),
        }
    }

    fn options(
        mode: RequestedExportMode,
        quality: QualityPreset,
        bitrate: BitrateChoice,
    ) -> ExportOptions {
        ExportOptions {
            requested_mode: mode,
            quality,
            codec_override: VideoCodecChoice::Auto,
            resolution: ResolutionCap::Original,
            fps: FpsChoice::Source,
            bitrate,
            container_override: None,
            copy_audio: false,
            gif: GifSettings::default(),
            output_path: PathBuf::from("out.mp4"),
        }
    }

    fn plan(
        index: &FrameIndex,
        start: usize,
        end_inclusive: usize,
        mode: RequestedExportMode,
        quality: QualityPreset,
        bitrate: BitrateChoice,
    ) -> ExportPlan {
        plan_export(
            &selection(index, start, end_inclusive),
            index,
            Some(&probe()),
            &options(mode, quality, bitrate),
            &CodecCapabilityTable::default(),
            &EncoderProfileTable::default(),
            &[],
        )
    }

    #[test]
    fn copy_estimate_follows_the_selected_packets_not_the_file_average() {
        let index = index_from(&sizes_30(), |_| true, false, true);
        let quiet = plan(
            &index,
            0,
            4,
            RequestedExportMode::Native,
            QualityPreset::Native,
            BitrateChoice::Auto,
        );
        assert_eq!(quiet.mode, ExportMode::Copy);
        assert!(
            quiet.estimated_size_bytes < 20_000,
            "quiet slice estimated {}",
            quiet.estimated_size_bytes
        );

        let busy = plan(
            &index,
            10,
            19,
            RequestedExportMode::Native,
            QualityPreset::Native,
            BitrateChoice::Auto,
        );
        assert_eq!(busy.mode, ExportMode::Copy);
        assert!(
            (190_000..230_000).contains(&busy.estimated_size_bytes),
            "busy slice estimated {}",
            busy.estimated_size_bytes
        );
    }

    #[test]
    fn smart_estimate_keeps_copied_gop_bytes() {
        let index = index_from(&sizes_30(), |i| i % 10 == 0, true, true);
        let plan = plan(
            &index,
            5,
            24,
            RequestedExportMode::Native,
            QualityPreset::Native,
            BitrateChoice::Auto,
        );
        assert_eq!(plan.mode, ExportMode::Smart);
        assert!(plan.encoder_args.iter().any(|a| a == "stitchable=1"));
        assert!(
            (190_000..250_000).contains(&plan.estimated_size_bytes),
            "smart estimate {}",
            plan.estimated_size_bytes
        );
    }

    #[test]
    fn auto_reencode_is_constant_quality_and_scales_with_the_slice() {
        let index = index_from(&sizes_30(), |_| true, false, true);
        let high = plan(
            &index,
            10,
            19,
            RequestedExportMode::Custom,
            QualityPreset::High,
            BitrateChoice::Auto,
        );
        assert_eq!(high.mode, ExportMode::Full);
        assert!(high.target_bitrate_kbps.is_none());
        assert!(
            high.encoder_args
                .windows(2)
                .any(|w| w[0] == "-crf" && w[1] == "19")
        );
        assert!(
            (140_000..190_000).contains(&high.estimated_size_bytes),
            "quality estimate {}",
            high.estimated_size_bytes
        );

        let native = {
            let mut unreliable = index.clone();
            unreliable.reliable = false;
            plan(
                &unreliable,
                10,
                19,
                RequestedExportMode::Native,
                QualityPreset::Native,
                BitrateChoice::Auto,
            )
        };
        assert_eq!(native.mode, ExportMode::Full);
        assert!(native.target_bitrate_kbps.is_none());
        assert!(
            native
                .encoder_args
                .windows(2)
                .any(|w| w[0] == "-crf" && w[1] == "15")
        );
    }

    #[test]
    fn explicit_bitrate_still_targets_that_rate() {
        let index = index_from(&sizes_30(), |_| true, false, true);
        let plan = plan(
            &index,
            10,
            19,
            RequestedExportMode::Custom,
            QualityPreset::High,
            BitrateChoice::Mbps8,
        );
        assert_eq!(plan.target_bitrate_kbps, Some(8_000));
        assert!(
            plan.encoder_args
                .windows(2)
                .any(|w| w[0] == "-b:v" && w[1] == "8000k")
        );
        assert!(
            (300_000..400_000).contains(&plan.estimated_size_bytes),
            "bitrate estimate {}",
            plan.estimated_size_bytes
        );
    }
}
