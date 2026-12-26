use crate::encoders::{fast_encoder, pick_encoder};
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportMode, ExportOptions, ExportPlan,
    ExportSegment, FrameIndex, MediaProbeInfo, NATIVE_AUDIO_BITRATE, NATIVE_REENCODE_SIZE_FACTOR,
    RequestedExportMode, SegmentKind, StreamAction, StreamPlan, TrimSelection,
};
use std::path::{Path, PathBuf};

/// A time just after the start of the keyframe that frame `idx` is decoded from. Anything earlier
/// makes a demuxer go to the keyframe before it, and decode a whole GOP for nothing.
fn keyframe_seek(index: &FrameIndex, idx: usize) -> i64 {
    let kf = index.last_keyframe_at_or_before(idx).unwrap_or(idx);
    index
        .timestamp(kf)
        .map_or(0, |t| t.to_micros() + compute_eps_us(index, kf, kf))
}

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

pub(crate) fn has_audio(probe: Option<&MediaProbeInfo>) -> bool {
    probe.is_none_or(|p| !p.audio_streams.is_empty())
}

fn source_audio_bps(probe: Option<&MediaProbeInfo>) -> f64 {
    probe
        .and_then(|p| p.audio_streams.first())
        .and_then(|a| a.bit_rate)
        .unwrap_or(160_000) as f64
}

pub(crate) fn audio_bytes_for(
    clip_secs: f64,
    probe: Option<&MediaProbeInfo>,
    copy_audio: bool,
) -> f64 {
    if !has_audio(probe) {
        return 0.0;
    }
    let bps = if copy_audio {
        source_audio_bps(probe)
    } else {
        // WebM re-encode to Opus. "256k" -> bits per second.
        NATIVE_AUDIO_BITRATE
            .trim_end_matches('k')
            .parse::<f64>()
            .unwrap_or(256.0)
            * 1000.0
    };
    bps * clip_secs.max(0.0) / 8.0
}

/// Mux overhead on top of elementary video + audio bytes.
pub(crate) fn muxed_size(video_bytes: f64, audio_bytes: f64) -> u64 {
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

/// Re-encoded bytes relative to the source packets of those same frames.
fn reencode_size_factor() -> f64 {
    NATIVE_REENCODE_SIZE_FACTOR
}

pub(crate) fn rate_label(args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        let label = match args[i].as_str() {
            "-crf" => args.get(i + 1).map(|v| format!("CRF {v}")),
            "-cq" => args.get(i + 1).map(|v| format!("CQ {v}")),
            "-global_quality" => args.get(i + 1).map(|v| format!("ICQ {v}")),
            "-qp_i" => args.get(i + 1).map(|v| format!("CQP {v}")),
            _ => None,
        };
        if let Some(label) = label {
            return label;
        }
        i += 1;
    }
    if args.iter().any(|a| a == "-rate_control")
        && let Some(pos) = args.iter().position(|a| a == "-quality")
        && let Some(v) = args.get(pos + 1)
    {
        return format!("Q {v}");
    }
    "CQ".into()
}

/// Smart-render video bytes: copied GOPs at their real packet size, re-encoded
/// ends at ~the source size of those same frames (CRF 15 is near the recording).
pub(crate) fn smart_video_bytes(index: &FrameIndex, segments: &[ExportSegment]) -> Option<f64> {
    let mut total = 0.0;
    for seg in segments {
        let bytes = index.packet_bytes(seg.start_frame, seg.end_frame_exclusive)? as f64;
        let mult = if seg.kind == SegmentKind::Reencode {
            reencode_size_factor()
        } else {
            1.0
        };
        total += bytes * mult;
    }
    Some(total)
}

fn estimate_export_bytes(
    selection: &TrimSelection,
    index: &FrameIndex,
    probe: Option<&MediaProbeInfo>,
    clip_secs: f64,
    segments: &[ExportSegment],
    mode: ExportMode,
    copy_audio: bool,
) -> u64 {
    let audio = audio_bytes_for(clip_secs, probe, copy_audio);
    let start = segments.first().map(|s| s.start_frame).unwrap_or(0);
    let end = segments
        .last()
        .map(|s| s.end_frame_exclusive)
        .unwrap_or(start);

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
    muxed_size(base * reencode_size_factor(), audio)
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

/// Plan a Native or GIF export.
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
    let smart_codec = cap.is_some_and(|c| c.smart_render);

    let eps = compute_eps_us(index, in_idx, out_idx);
    let pts_i = index.timestamp(in_idx).map(|t| t.to_micros()).unwrap_or(0);
    let pts_n = index
        .exclusive_end(out_idx)
        .map(|t| t.to_micros())
        .unwrap_or(pts_i);
    let pts_out = index
        .timestamp(out_idx)
        .map(|t| t.to_micros())
        .unwrap_or(pts_i);
    let verify_point = |idx, pts: i64| (keyframe_seek(index, idx), (pts - eps).max(0));
    let verify_seek_us = [verify_point(in_idx, pts_i), verify_point(out_idx, pts_out)];

    // Animated GIF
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
            "GIF / {} fps / {} / {} colors",
            options.gif.fps, width_str, options.gif.max_colors
        );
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
                keyframe_seek_us: keyframe_seek(index, in_idx),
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
            gif: options.gif.clone(),
            expected_frame_count: ((clip_secs * options.gif.fps as f64).round() as usize).max(1),
            expected_duration_us: (pts_n - pts_i).max(0),
            estimated_size_bytes: est_bytes,
            ui_label,
            probe: probe.cloned(),
            verify_seek_us,
            edit_list: None,
            spans: Vec::new(),
            hardware_decode: options.hardware_decode,
            in_process: false,
        };
    }

    let container = pick_output_container(&selection.source_path, probe, None);
    let keep_audio = container != "webm";
    let mp4_family = matches!(container.as_str(), "mp4" | "m4v" | "mov")
        && probe.is_some_and(|p| p.format_name.split(',').any(|f| f == "mov" || f == "mp4"));

    // Hardware encoders don't receive the HDR10 metadata; HDR sources use the software encoder.
    let source_hdr = probe.and_then(|p| p.video.as_ref()).is_some_and(|v| {
        matches!(
            v.color_transfer.as_deref(),
            Some("smpte2084" | "arib-std-b67")
        )
    });
    let dolby_vision = probe
        .and_then(|p| p.video.as_ref())
        .is_some_and(|v| v.dolby_vision);
    let full_hw: &[String] = if source_hdr { &[] } else { available_hw };
    let build_full = |reason: &str| -> ExportPlan {
        let (enc, enc_args) = pick_encoder(encoders, &video_codec, full_hw, false);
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
        if has_audio(probe) {
            streams.push(StreamPlan {
                map_spec: "0:a?".into(),
                kind: "audio".into(),
                action: if keep_audio {
                    StreamAction::Copy
                } else {
                    StreamAction::Reencode {
                        encoder: "libopus".into(),
                    }
                },
            });
        }

        let segments = vec![ExportSegment {
            kind: SegmentKind::Reencode,
            start_frame: in_idx,
            end_frame_exclusive: out_idx + 1,
            start_us: pts_i,
            end_us: pts_n,
            seek_us,
            keyframe_seek_us: keyframe_seek(index, in_idx),
            duration_us: dur_us,
        }];
        let est_bytes = estimate_export_bytes(
            selection,
            index,
            probe,
            clip_secs,
            &segments,
            ExportMode::Full,
            keep_audio,
        );
        ExportPlan {
            mode: ExportMode::Full,
            segments,
            streams,
            container: container.clone(),
            video_encoder: Some(enc.clone()),
            encoder_args: enc_args.clone(),
            gif: options.gif.clone(),
            expected_frame_count: (out_idx + 1).saturating_sub(in_idx),
            expected_duration_us: (pts_n - pts_i).max(0),
            estimated_size_bytes: est_bytes,
            ui_label: if dolby_vision {
                format!(
                    "CONSTANT QUALITY / {} / {reason} / DOLBY VISION NOT KEPT",
                    rate_label(&enc_args)
                )
            } else {
                format!("CONSTANT QUALITY / {} / {reason}", rate_label(&enc_args))
            },
            probe: probe.cloned(),
            verify_seek_us,
            edit_list: None,
            spans: Vec::new(),
            hardware_decode: options.hardware_decode,
            in_process: false,
        }
    };

    if let RequestedExportMode::Custom(settings) = options.requested_mode {
        let mut plan = build_full("CUSTOM");
        let hardware = settings
            .fast
            .then(|| fast_encoder(encoders, available_hw))
            .flatten();
        crate::custom::configure(&mut plan, settings, index, hardware);
        return plan;
    }

    if force_full {
        return build_full("EXACT CUT");
    }

    // Copy when both ends are packet-aligned, otherwise encode only the frames at the ends if the
    // codec allows it, otherwise all of them.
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
            keyframe_seek_us: keyframe_seek(index, in_idx),
            duration_us: dur_us,
        }];
        let est_bytes = estimate_export_bytes(
            selection,
            index,
            probe,
            clip_secs,
            &segments,
            ExportMode::Copy,
            true,
        );
        return ExportPlan {
            mode: ExportMode::Copy,
            segments,
            streams,
            container,
            video_encoder: None,
            encoder_args: Vec::new(),
            gif: options.gif.clone(),
            expected_frame_count: (out_idx + 1).saturating_sub(in_idx),
            expected_duration_us: (pts_n - pts_i).max(0),
            estimated_size_bytes: est_bytes,
            ui_label: "LOSSLESS STREAM COPY".into(),
            probe: probe.cloned(),
            verify_seek_us,
            edit_list: None,
            spans: Vec::new(),
            hardware_decode: options.hardware_decode,
            in_process: mp4_family,
        };
    }

    // Edit-list exact cut: copy whole GOPs around the selection and hide the extra frames.
    if options.edit_list
        && mp4_family
        && index.reliable
        && can_copy_codec
        && let Some(k0) = index.last_keyframe_at_or_before(in_idx)
    {
        let k_end = index
            .first_keyframe_at_or_after(out_idx + 1)
            .unwrap_or(index.len());
        if index.is_copy_eligible_start(k0, trust_kf) && index.is_copy_eligible_end(k_end - 1) {
            let start_us = index.timestamp(k0).map(|t| t.to_micros()).unwrap_or(pts_i);
            let end_us = if k_end >= index.len() {
                index
                    .exclusive_end(index.len() - 1)
                    .map(|t| t.to_micros())
                    .unwrap_or(pts_n)
            } else {
                index
                    .timestamp(k_end)
                    .map(|t| t.to_micros())
                    .unwrap_or(pts_n)
            };
            let seek_us = if k0 == 0 { start_us } else { start_us + eps };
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
            let segments = vec![ExportSegment {
                kind: SegmentKind::Copy,
                start_frame: k0,
                end_frame_exclusive: k_end,
                start_us,
                end_us,
                seek_us,
                keyframe_seek_us: keyframe_seek(index, k0),
                duration_us: (end_us - eps - seek_us).max(1),
            }];
            let est_bytes = estimate_export_bytes(
                selection,
                index,
                probe,
                (end_us - start_us).max(0) as f64 / 1_000_000.0,
                &segments,
                ExportMode::Copy,
                true,
            );
            return ExportPlan {
                mode: ExportMode::Copy,
                segments,
                streams,
                container,
                video_encoder: None,
                encoder_args: Vec::new(),
                gif: options.gif.clone(),
                expected_frame_count: out_idx + 1 - in_idx,
                expected_duration_us: (pts_n - pts_i).max(0),
                estimated_size_bytes: est_bytes,
                ui_label: "EXACT CUT / EDIT LIST / NO RE-ENCODE".into(),
                probe: probe.cloned(),
                verify_seek_us,
                edit_list: Some((in_idx - k0, out_idx + 1 - in_idx)),
                spans: Vec::new(),
                hardware_decode: options.hardware_decode,
                in_process: true,
            };
        }
    }

    // Without reordering, a copy can stop after any frame, so there is no end to encode.
    let ordered = index.reliable && !index.has_reordering;
    let h264 = cap.is_some_and(|c| c.name == "h264");
    // FFmpeg joins encoded and copied packets of H.264 as well, but not of other codecs.
    let in_process = mp4_family && (ordered || h264 && index.reliable);

    // Re-encode the open GOP ends and copy the middle. A single odd timestamp
    // must not force the whole selection through a full re-encode; pure copy
    // still requires a reliable index because it slices original packets.
    let can_smart = smart_codec && (h264 || in_process);
    if can_smart && let Some(k1) = index.first_keyframe_at_or_after(in_idx) {
        let out_excl = out_idx + 1;
        let k2_opt = if ordered || out_excl >= index.len() {
            Some(out_excl.min(index.len()))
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

            if k1 > in_idx
                && let Some(head_end) = index.timestamp(k1)
            {
                let head_end_us = head_end.to_micros();
                let s = (pts_i - eps).max(0);
                let e = head_end_us - eps;
                segments.push(ExportSegment {
                    kind: SegmentKind::Reencode,
                    start_frame: in_idx,
                    end_frame_exclusive: k1,
                    start_us: pts_i,
                    end_us: head_end_us,
                    seek_us: s,
                    keyframe_seek_us: keyframe_seek(index, in_idx),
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
                    keyframe_seek_us: keyframe_seek(index, k1),
                    duration_us: (mid_e - mid_s).max(1),
                });
            }

            if k2 < out_excl
                && let Some(tail_start) = index.timestamp(k2)
            {
                let tail_start_us = tail_start.to_micros();
                let s = (tail_start_us - eps).max(0);
                let e = pts_n - eps;
                segments.push(ExportSegment {
                    kind: SegmentKind::Reencode,
                    start_frame: k2,
                    end_frame_exclusive: out_excl,
                    start_us: tail_start_us,
                    end_us: pts_n,
                    seek_us: s,
                    keyframe_seek_us: keyframe_seek(index, k2),
                    duration_us: (e - s).max(1),
                });
            }

            let (enc, enc_args) = pick_encoder(encoders, &video_codec, full_hw, true);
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
                container != "webm",
            );
            return ExportPlan {
                mode: ExportMode::Smart,
                segments,
                streams,
                container,
                gif: options.gif.clone(),
                expected_frame_count: out_excl - in_idx,
                expected_duration_us: (pts_n - pts_i).max(0),
                estimated_size_bytes: est_bytes,
                ui_label: format!(
                    "SMART RENDER / {} EDGES / COPY MIDDLE",
                    rate_label(&enc_args)
                ),
                video_encoder: Some(enc),
                encoder_args: enc_args,
                probe: probe.cloned(),
                verify_seek_us,
                edit_list: None,
                spans: Vec::new(),
                hardware_decode: options.hardware_decode,
                in_process,
            };
        }
    }

    if !can_smart {
        return build_full(codec_label(&video_codec));
    }
    if index.first_keyframe_at_or_after(0).is_none() {
        return build_full("NO KEYFRAMES");
    }
    let mut plan = build_full("INSIDE ONE GOP");
    if in_process {
        // Nothing to copy, but all of it is as short as the edge of a longer cut. Without packets
        // next to it that it has to fit, any H.264 encoder will do.
        let (enc, enc_args) = pick_encoder(encoders, &video_codec, full_hw, !h264);
        plan.ui_label = format!(
            "CONSTANT QUALITY / {} / INSIDE ONE GOP",
            rate_label(&enc_args)
        );
        plan.streams[0].action = StreamAction::Reencode {
            encoder: enc.clone(),
        };
        (plan.video_encoder, plan.encoder_args) = (Some(enc), enc_args);
        plan.in_process = true;
    }
    plan
}

fn codec_label(codec: &str) -> &'static str {
    match codec.to_ascii_lowercase().as_str() {
        "h264" | "avc" | "avc1" => "H.264",
        "hevc" | "h265" | "hvc1" | "hev1" => "H.265",
        "av1" | "av01" => "AV1",
        "vp9" | "vp09" => "VP9",
        "prores" => "PRORES",
        _ => "THIS CODEC",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_core::{
        CodecCapabilityTable, EncoderProfileTable, ExportOptions, FileFingerprint, FrameEntry,
        FrameRef, GifSettings, MediaProbeInfo, Rational, TrimSelection, VideoStreamInfo,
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
            streams: vec![],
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
                hdr10: None,
                dolby_vision: false,
                has_b_frames: 2,
            }),
            audio_streams: Vec::new(),
            subtitle_streams: Vec::new(),
            data_streams: Vec::new(),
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

    fn options(mode: RequestedExportMode) -> ExportOptions {
        ExportOptions {
            requested_mode: mode,
            gif: GifSettings::default(),
            output_path: PathBuf::from("out.mp4"),
            edit_list: false,
            hardware_decode: true,
        }
    }

    fn plan(
        index: &FrameIndex,
        start: usize,
        end_inclusive: usize,
        mode: RequestedExportMode,
    ) -> ExportPlan {
        plan_of(&probe(), "clip.mp4", index, (start, end_inclusive), mode)
    }

    fn plan_of(
        probe: &MediaProbeInfo,
        file: &str,
        index: &FrameIndex,
        (start, end_inclusive): (usize, usize),
        mode: RequestedExportMode,
    ) -> ExportPlan {
        plan_export(
            &TrimSelection {
                source_path: PathBuf::from(file),
                ..selection(index, start, end_inclusive)
            },
            index,
            Some(probe),
            &options(mode),
            &CodecCapabilityTable::default(),
            &EncoderProfileTable::default(),
            &[],
        )
    }

    /// A native export of a file with another codec, whose GOPs are ten frames.
    fn plan_codec(codec: &str, file: &str, reorder: bool, frames: (usize, usize)) -> ExportPlan {
        let mut probe = probe();
        probe.video.as_mut().unwrap().codec_name = codec.into();
        if file.ends_with("mkv") {
            probe.format_name = "matroska,webm".into();
        }
        let index = index_from(&sizes_30(), |i| i % 10 == 0, reorder, true);
        plan_of(&probe, file, &index, frames, RequestedExportMode::Native)
    }

    /// Whether every segment is encoded, and its frames.
    fn layout(plan: &ExportPlan) -> Vec<(bool, usize, usize)> {
        let part = |s: &ExportSegment| {
            let encoded = s.kind == SegmentKind::Reencode;
            (encoded, s.start_frame, s.end_frame_exclusive)
        };
        plan.segments.iter().map(part).collect()
    }

    #[test]
    fn copy_estimate_follows_the_selected_packets_not_the_file_average() {
        let index = index_from(&sizes_30(), |_| true, false, true);
        let quiet = plan(&index, 0, 4, RequestedExportMode::Native);
        assert_eq!(quiet.mode, ExportMode::Copy);
        assert!(
            quiet.estimated_size_bytes < 20_000,
            "quiet slice estimated {}",
            quiet.estimated_size_bytes
        );

        let busy = plan(&index, 10, 19, RequestedExportMode::Native);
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
        let plan = plan(&index, 5, 24, RequestedExportMode::Native);
        assert_eq!(plan.mode, ExportMode::Smart);
        assert!(plan.encoder_args.iter().any(|a| a == "stitchable=1"));
        assert!(
            plan.encoder_args
                .windows(2)
                .any(|w| w[0] == "-crf" && w[1] == "15")
        );
        assert!(
            (190_000..250_000).contains(&plan.estimated_size_bytes),
            "smart estimate {}",
            plan.estimated_size_bytes
        );
    }

    #[test]
    fn full_native_is_constant_quality_of_the_slice() {
        let index = index_from(&sizes_30(), |i| i == 0, false, true);
        let native = plan(&index, 10, 19, RequestedExportMode::Native);
        assert_eq!(native.mode, ExportMode::Full);
        assert!(native.ui_label.contains("INSIDE ONE GOP"));
        assert!(
            native
                .encoder_args
                .windows(2)
                .any(|w| w[0] == "-crf" && w[1] == "15")
        );
        assert!(!native.encoder_args.iter().any(|a| a == "-b:v"));
        assert!(
            (200_000..250_000).contains(&native.estimated_size_bytes),
            "quality estimate {}",
            native.estimated_size_bytes
        );
    }

    #[test]
    fn odd_timestamps_still_smart_render_when_keyframes_span_the_cut() {
        let mut index = index_from(&sizes_30(), |i| i % 10 == 0, true, true);
        index.reliable = false;
        let plan = plan(&index, 5, 24, RequestedExportMode::Native);
        assert_eq!(plan.mode, ExportMode::Smart);
        assert!(!plan.in_process);
    }

    #[test]
    fn only_b_frames_need_an_encoded_end() {
        let (head, tail) = ((true, 5, 10), (true, 20, 25));
        let reordered = plan_codec("h264", "clip.mp4", true, (5, 24));
        assert_eq!(layout(&reordered), [head, (false, 10, 20), tail]);
        let ordered = plan_codec("h264", "clip.mp4", false, (5, 24));
        assert_eq!(layout(&ordered), [head, (false, 10, 25)]);
        for plan in [reordered, ordered] {
            assert_eq!(plan.mode, ExportMode::Smart);
            assert!(plan.in_process);
        }
        // In other containers FFmpeg joins the parts.
        let mkv = plan_codec("h264", "clip.mkv", true, (5, 24));
        assert_eq!((mkv.mode, mkv.in_process), (ExportMode::Smart, false));
    }

    #[test]
    fn av1_is_smart_rendered_only_without_ffmpeg() {
        let mp4 = plan_codec("av1", "clip.mp4", false, (5, 24));
        assert_eq!((mp4.mode, mp4.in_process), (ExportMode::Smart, true));
        assert_eq!(layout(&mp4), [(true, 5, 10), (false, 10, 25)]);
        assert_eq!(mp4.video_encoder.as_deref(), Some("libsvtav1"));
        for other in [
            plan_codec("av1", "clip.mkv", false, (5, 24)),
            // Hidden frames that later ones need.
            plan_codec("av1", "clip.mp4", true, (5, 24)),
            plan_codec("hevc", "clip.mp4", false, (5, 24)),
        ] {
            assert_eq!((other.mode, other.in_process), (ExportMode::Full, false));
        }
    }

    #[test]
    fn a_cut_inside_one_gop_is_encoded_like_an_edge() {
        for codec in ["av1", "h264"] {
            let plan = plan_codec(codec, "clip.mp4", false, (2, 8));
            assert_eq!((plan.mode, plan.in_process), (ExportMode::Full, true));
            assert_eq!(layout(&plan), [(true, 2, 9)]);
            assert!(plan.ui_label.contains("INSIDE ONE GOP"));
        }
    }

    /// A seek to before the keyframe makes a demuxer start at the one before that.
    #[test]
    fn seeks_lie_just_inside_the_keyframe_that_is_needed() {
        let index = index_from(&sizes_30(), |i| i % 10 == 0, true, true);
        let at = |frame: usize| index.timestamp(frame).unwrap().to_micros();
        let inside = |seek: i64, frame: usize| (at(frame) + 1..at(frame + 1)).contains(&seek);
        let plan = plan(&index, 5, 24, RequestedExportMode::Native);
        for (segment, keyframe) in plan.segments.iter().zip([0, 10, 20]) {
            assert!(inside(segment.keyframe_seek_us, keyframe), "{segment:?}");
        }
        for ((seek, target), (keyframe, frame)) in
            plan.verify_seek_us.iter().zip([(0, 5), (20, 24)])
        {
            assert!(inside(*seek, keyframe), "{seek} for frame {keyframe}");
            assert!(inside(*target, frame - 1), "{target} for frame {frame}");
        }
    }
}
