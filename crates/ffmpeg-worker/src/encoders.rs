use media_core::{EncoderProfileTable, QualityPreset};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Probe candidate hardware encoders with the rate-control arguments export will actually use.
///
/// Returned names may carry a suffix:
/// - `h264_amf@qvbr` / `h264_amf@cqp` — which AMD rate control survived the probe
/// - `h264_nvenc@legacy` — the driver rejects the p1–p7 presets and needs `medium`/`fast`
pub fn detect_hardware_encoders(ffmpeg_path: &Path, table: &EncoderProfileTable) -> Vec<String> {
    let mut tested = Vec::new();
    let mut working = Vec::new();

    for cfg in table.codecs.values() {
        for enc in &cfg.hardware_priority {
            if tested.iter().any(|seen: &String| seen == enc) {
                continue;
            }
            tested.push(enc.clone());
            if let Some(tagged) = probe_encoder(ffmpeg_path, enc) {
                working.push(tagged);
            }
        }
    }
    working
}

fn probe_encoder(ffmpeg_path: &Path, encoder: &str) -> Option<String> {
    if encoder.ends_with("_amf") {
        if probe_with(
            ffmpeg_path,
            encoder,
            &[
                "-quality",
                "balanced",
                "-rc",
                "qvbr",
                "-qvbr_quality_level",
                "38",
            ],
        ) {
            return Some(format!("{encoder}@qvbr"));
        }
        if probe_with(
            ffmpeg_path,
            encoder,
            &[
                "-quality", "balanced", "-rc", "cqp", "-qp_i", "20", "-qp_p", "20",
            ],
        ) {
            return Some(format!("{encoder}@cqp"));
        }
        return None;
    }

    if encoder.ends_with("_nvenc") {
        if probe_with(
            ffmpeg_path,
            encoder,
            &["-preset", "p4", "-rc", "vbr", "-cq", "20", "-b:v", "0"],
        ) {
            return Some(encoder.to_string());
        }
        if probe_with(
            ffmpeg_path,
            encoder,
            &["-preset", "medium", "-rc", "vbr", "-cq", "20", "-b:v", "0"],
        ) {
            return Some(format!("{encoder}@legacy"));
        }
        return None;
    }

    let extra: &[&str] = if encoder.ends_with("_qsv") {
        &["-preset", "veryfast", "-global_quality", "20"]
    } else if encoder.ends_with("_mf") {
        &["-rate_control", "quality", "-quality", "80"]
    } else {
        &[]
    };
    probe_with(ffmpeg_path, encoder, extra).then(|| encoder.to_string())
}

fn probe_with(ffmpeg_path: &Path, encoder: &str, extra: &[&str]) -> bool {
    let mut cmd = Command::new(ffmpeg_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut args: Vec<&str> = vec![
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=640x360:r=30:d=0.1",
        "-pix_fmt",
        "yuv420p",
        "-frames:v",
        "1",
        "-c:v",
        encoder,
    ];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["-f", "null", "-"]);

    let res = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    res.is_ok_and(|s| s.success())
}

pub fn hw_encoder_id(tagged: &str) -> &str {
    tagged.split('@').next().unwrap_or(tagged)
}

fn hw_tag<'a>(available: &'a [String], encoder: &str) -> Option<&'a str> {
    available.iter().find_map(|entry| {
        let (name, tag) = entry.split_once('@').unwrap_or((entry.as_str(), ""));
        (name == encoder).then_some(tag)
    })
}

fn list_has_encoder(available: &[String], encoder: &str) -> bool {
    available
        .iter()
        .any(|entry| hw_encoder_id(entry) == encoder)
}

pub fn is_hardware_encoder(encoder: &str) -> bool {
    let id = hw_encoder_id(encoder);
    id.contains("_nvenc")
        || id.contains("_amf")
        || id.contains("_qsv")
        || id.contains("_mf")
        || id.contains("_vaapi")
        || id.contains("_videotoolbox")
}

fn codec_family(encoder: &str) -> &'static str {
    let id = hw_encoder_id(encoder);
    if id.contains("265") || id.contains("hevc") {
        "hevc"
    } else if id.contains("av1") {
        "av1"
    } else if id.contains("vp9") {
        "vp9"
    } else {
        "h264"
    }
}

/// Pick the best encoder and its arguments.
/// `target_bitrate_kbps == None` selects constant-quality rate control.
pub fn pick_encoder(
    table: &EncoderProfileTable,
    codec_name: &str,
    available_hw: &[String],
    quality: QualityPreset,
    target_bitrate_kbps: Option<u32>,
    for_smart_render: bool,
) -> (String, Vec<String>) {
    let cfg = table
        .config_for(codec_name)
        .or_else(|| table.config_for("h264"));

    let Some(cfg) = cfg else {
        return (
            "libx264".to_string(),
            args_for_encoder(
                "libx264",
                quality,
                target_bitrate_kbps,
                for_smart_render,
                false,
                false,
            ),
        );
    };

    // Smart render concatenates new packets onto copied ones. Only x264
    // `stitchable=1` produces SPS/PPS that survive that join.
    let chosen = if for_smart_render && cfg.software_fallback == "libx264" {
        cfg.software_fallback.clone()
    } else {
        cfg.hardware_priority
            .iter()
            .find(|hw| list_has_encoder(available_hw, hw))
            .cloned()
            .unwrap_or_else(|| cfg.software_fallback.clone())
    };

    let legacy = hw_tag(available_hw, &chosen) == Some("legacy");
    let amf_qvbr = hw_tag(available_hw, &chosen) != Some("cqp");
    let args = args_for_encoder(
        &chosen,
        quality,
        target_bitrate_kbps,
        for_smart_render,
        amf_qvbr,
        legacy,
    );
    (chosen, args)
}

/// Next encoder after `failed_encoder` rejected its command.
/// AMF QVBR steps down to CQP on the same GPU. Any other hardware encoder steps down to software.
pub fn degrade_encoder(
    table: &EncoderProfileTable,
    failed_encoder: &str,
    failed_args: &[String],
    quality: QualityPreset,
    target_bitrate_kbps: Option<u32>,
) -> Option<(String, Vec<String>)> {
    let base = hw_encoder_id(failed_encoder);
    let tried_qvbr = failed_args.iter().any(|a| a == "qvbr");
    let tried_cqp = failed_args.iter().any(|a| a == "cqp");
    if base.ends_with("_amf") && tried_qvbr && !tried_cqp {
        let args = args_for_encoder(base, quality, target_bitrate_kbps, false, false, false);
        return Some((base.to_string(), args));
    }
    if is_hardware_encoder(base) {
        let (enc, args) = pick_encoder(
            table,
            codec_family(base),
            &[],
            quality,
            target_bitrate_kbps,
            false,
        );
        if enc == base {
            return None;
        }
        return Some((enc, args));
    }
    None
}

fn args_for_encoder(
    encoder: &str,
    quality: QualityPreset,
    target_bitrate_kbps: Option<u32>,
    for_smart_render: bool,
    amf_qvbr: bool,
    nvenc_legacy: bool,
) -> Vec<String> {
    if for_smart_render && encoder == "libx264" {
        return vec![
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            quality.x264_crf().to_string(),
            "-x264-params".into(),
            "stitchable=1".into(),
        ];
    }

    if let Some(kbps) = target_bitrate_kbps {
        return bitrate_args(encoder, kbps, nvenc_legacy);
    }

    let cq = quality.hw_cq().to_string();
    let crf = quality.x264_crf().to_string();

    match encoder {
        "libx264" => {
            let preset = match quality {
                QualityPreset::Native | QualityPreset::High => "veryfast",
                QualityPreset::Medium => "superfast",
                QualityPreset::Low => "ultrafast",
            };
            vec!["-preset".into(), preset.into(), "-crf".into(), crf]
        }
        "libx265" => {
            let preset = match quality {
                QualityPreset::Native | QualityPreset::High => "veryfast",
                QualityPreset::Medium => "superfast",
                QualityPreset::Low => "ultrafast",
            };
            let hevc_crf = (quality.x264_crf() + 2).to_string();
            vec!["-preset".into(), preset.into(), "-crf".into(), hevc_crf]
        }
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => {
            let preset = if nvenc_legacy {
                match quality {
                    QualityPreset::Native | QualityPreset::High => "medium",
                    QualityPreset::Medium => "fast",
                    QualityPreset::Low => "faster",
                }
            } else {
                match quality {
                    QualityPreset::Native | QualityPreset::High => "p4",
                    QualityPreset::Medium => "p3",
                    QualityPreset::Low => "p2",
                }
            };
            // `-b:v 0` leaves the CQ target uncapped so complex scenes can spend bits.
            vec![
                "-preset".into(),
                preset.into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                cq,
                "-b:v".into(),
                "0".into(),
            ]
        }
        "h264_qsv" | "hevc_qsv" | "av1_qsv" => vec![
            "-preset".into(),
            "veryfast".into(),
            "-global_quality".into(),
            cq,
        ],
        "h264_amf" | "hevc_amf" | "av1_amf" => {
            let speed = match quality {
                QualityPreset::Native | QualityPreset::High => "balanced",
                QualityPreset::Medium | QualityPreset::Low => "speed",
            };
            if amf_qvbr {
                vec![
                    "-quality".into(),
                    speed.into(),
                    "-rc".into(),
                    "qvbr".into(),
                    "-qvbr_quality_level".into(),
                    quality.amf_qvbr_level().to_string(),
                ]
            } else if encoder == "av1_amf" {
                let q = quality.amf_av1_cqp().to_string();
                vec![
                    "-quality".into(),
                    speed.into(),
                    "-rc".into(),
                    "cqp".into(),
                    "-qp_i".into(),
                    q.clone(),
                    "-qp_p".into(),
                    q,
                ]
            } else {
                vec![
                    "-quality".into(),
                    speed.into(),
                    "-rc".into(),
                    "cqp".into(),
                    "-qp_i".into(),
                    cq.clone(),
                    "-qp_p".into(),
                    cq,
                ]
            }
        }
        "h264_mf" | "hevc_mf" => {
            let q = match quality {
                QualityPreset::Native => "92",
                QualityPreset::High => "82",
                QualityPreset::Medium => "68",
                QualityPreset::Low => "52",
            };
            vec![
                "-rate_control".into(),
                "quality".into(),
                "-quality".into(),
                q.into(),
            ]
        }
        "libvpx-vp9" => {
            let vp9_crf = (quality.x264_crf() + 4).to_string();
            let cpu_used = match quality {
                QualityPreset::Native | QualityPreset::High => "5",
                QualityPreset::Medium | QualityPreset::Low => "6",
            };
            vec![
                "-crf".into(),
                vp9_crf,
                "-b:v".into(),
                "0".into(),
                "-deadline".into(),
                "good".into(),
                "-cpu-used".into(),
                cpu_used.into(),
                "-row-mt".into(),
                "1".into(),
            ]
        }
        "libsvtav1" => {
            let (preset, av1_crf) = match quality {
                QualityPreset::Native => ("8", "18"),
                QualityPreset::High => ("8", "24"),
                QualityPreset::Medium => ("10", "30"),
                QualityPreset::Low => ("12", "36"),
            };
            vec![
                "-preset".into(),
                preset.into(),
                "-crf".into(),
                av1_crf.into(),
            ]
        }
        _ => vec!["-crf".into(), crf],
    }
}

fn bitrate_args(encoder: &str, kbps: u32, nvenc_legacy: bool) -> Vec<String> {
    let bv = format!("{kbps}k");
    let maxrate = format!("{}k", (kbps as f64 * 1.25).round() as u32);
    let bufsize = format!("{}k", kbps.saturating_mul(2));
    match encoder {
        "libx264" | "libx265" => vec![
            "-preset".into(),
            "veryfast".into(),
            "-b:v".into(),
            bv,
            "-maxrate".into(),
            maxrate,
            "-bufsize".into(),
            bufsize,
        ],
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => vec![
            "-preset".into(),
            if nvenc_legacy { "fast" } else { "p4" }.into(),
            "-rc".into(),
            "vbr".into(),
            "-b:v".into(),
            bv,
            "-maxrate".into(),
            maxrate,
            "-bufsize".into(),
            bufsize,
        ],
        "h264_qsv" | "hevc_qsv" | "av1_qsv" => vec![
            "-preset".into(),
            "veryfast".into(),
            "-b:v".into(),
            bv,
            "-maxrate".into(),
            maxrate,
            "-bufsize".into(),
            bufsize,
        ],
        "h264_amf" | "hevc_amf" | "av1_amf" => vec![
            "-quality".into(),
            "balanced".into(),
            "-rc".into(),
            "vbr_peak".into(),
            "-b:v".into(),
            bv,
            "-maxrate".into(),
            maxrate,
        ],
        "h264_mf" | "hevc_mf" => vec!["-rate_control".into(), "cbr".into(), "-b:v".into(), bv],
        "libvpx-vp9" => vec![
            "-b:v".into(),
            bv,
            "-maxrate".into(),
            maxrate,
            "-bufsize".into(),
            bufsize,
            "-deadline".into(),
            "good".into(),
            "-cpu-used".into(),
            "5".into(),
            "-row-mt".into(),
            "1".into(),
        ],
        "libsvtav1" => vec![
            "-preset".into(),
            "8".into(),
            "-b:v".into(),
            bv,
            "-maxrate".into(),
            maxrate,
        ],
        _ => vec!["-b:v".into(), bv],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> EncoderProfileTable {
        EncoderProfileTable::default()
    }

    fn pair<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
        args.iter()
            .position(|a| a == key)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    #[test]
    fn auto_bitrate_uses_constant_quality_not_a_target() {
        let (enc, args) = pick_encoder(&table(), "h264", &[], QualityPreset::Native, None, false);
        assert_eq!(enc, "libx264");
        assert_eq!(pair(&args, "-crf"), Some("15"));
        assert_eq!(pair(&args, "-preset"), Some("veryfast"));
        assert!(pair(&args, "-b:v").is_none());
    }

    #[test]
    fn explicit_bitrate_still_targets_that_rate() {
        let (_enc, args) = pick_encoder(
            &table(),
            "h264",
            &[],
            QualityPreset::High,
            Some(8_000),
            false,
        );
        assert_eq!(pair(&args, "-b:v"), Some("8000k"));
        assert!(pair(&args, "-crf").is_none());
    }

    #[test]
    fn nvenc_cq_is_uncapped() {
        let (enc, args) = pick_encoder(
            &table(),
            "h264",
            &["h264_nvenc".into()],
            QualityPreset::Native,
            None,
            false,
        );
        assert_eq!(enc, "h264_nvenc");
        assert_eq!(pair(&args, "-cq"), Some("16"));
        assert_eq!(pair(&args, "-b:v"), Some("0"));
        assert_eq!(pair(&args, "-preset"), Some("p4"));
    }

    #[test]
    fn legacy_nvenc_uses_named_presets() {
        let (_enc, args) = pick_encoder(
            &table(),
            "h264",
            &["h264_nvenc@legacy".into()],
            QualityPreset::Native,
            None,
            false,
        );
        assert_eq!(pair(&args, "-preset"), Some("medium"));
        assert_eq!(pair(&args, "-cq"), Some("16"));
    }

    #[test]
    fn amf_prefers_qvbr_and_falls_back_to_cqp() {
        let (enc, args) = pick_encoder(
            &table(),
            "h264",
            &["h264_amf@qvbr".into()],
            QualityPreset::Native,
            None,
            false,
        );
        assert_eq!(enc, "h264_amf");
        assert_eq!(pair(&args, "-rc"), Some("qvbr"));
        assert_eq!(pair(&args, "-qvbr_quality_level"), Some("46"));

        let (enc, args) = pick_encoder(
            &table(),
            "h264",
            &["h264_amf@cqp".into()],
            QualityPreset::Native,
            None,
            false,
        );
        assert_eq!(enc, "h264_amf");
        assert_eq!(pair(&args, "-rc"), Some("cqp"));
        assert_eq!(pair(&args, "-qp_i"), Some("16"));

        let qvbr_args = pick_encoder(
            &table(),
            "h264",
            &["h264_amf@qvbr".into()],
            QualityPreset::High,
            None,
            false,
        )
        .1;
        let stepped = degrade_encoder(&table(), "h264_amf", &qvbr_args, QualityPreset::High, None)
            .expect("qvbr degrades");
        assert_eq!(stepped.0, "h264_amf");
        assert_eq!(pair(&stepped.1, "-rc"), Some("cqp"));
        let software = degrade_encoder(&table(), "h264_amf", &stepped.1, QualityPreset::High, None)
            .expect("cqp degrades to software");
        assert_eq!(software.0, "libx264");
        assert_eq!(pair(&software.1, "-crf"), Some("19"));
    }

    #[test]
    fn smart_render_stays_on_stitchable_x264() {
        let (enc, args) = pick_encoder(
            &table(),
            "h264",
            &["h264_nvenc".into(), "h264_amf@qvbr".into()],
            QualityPreset::Native,
            None,
            true,
        );
        assert_eq!(enc, "libx264");
        assert_eq!(pair(&args, "-crf"), Some("15"));
        assert_eq!(pair(&args, "-x264-params"), Some("stitchable=1"));
    }
}
