use media_core::{EncoderProfileTable, QualityPreset};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Probe candidate hardware encoders with a fast one-frame synthetic test encode (Section 6.5).
pub fn detect_hardware_encoders(ffmpeg_path: &Path, table: &EncoderProfileTable) -> Vec<String> {
    let mut tested = Vec::new();
    let mut working = Vec::new();

    for cfg in table.codecs.values() {
        for enc in &cfg.hardware_priority {
            if tested.contains(enc) {
                continue;
            }
            tested.push(enc.clone());
            if probe_single_encoder(ffmpeg_path, enc) {
                working.push(enc.clone());
            }
        }
    }
    working
}

fn probe_single_encoder(ffmpeg_path: &Path, encoder: &str) -> bool {
    let mut cmd = Command::new(ffmpeg_path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let res = cmd
        .args([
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
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    res.is_ok_and(|s| s.success())
}

/// Pick the best encoder and tuned arguments for `codec_name`, `QualityPreset`, and optional target bitrate.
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
            args_for_encoder("libx264", quality, target_bitrate_kbps, for_smart_render),
        );
    };

    // For smart render, prefer software libx264 stitchable=1 for guaranteed SPS/PPS compatibility.
    let chosen = if for_smart_render && cfg.software_fallback == "libx264" {
        cfg.software_fallback.clone()
    } else {
        cfg.hardware_priority
            .iter()
            .find(|hw| available_hw.iter().any(|a| a == *hw))
            .cloned()
            .unwrap_or_else(|| cfg.software_fallback.clone())
    };

    let args = args_for_encoder(&chosen, quality, target_bitrate_kbps, for_smart_render);
    (chosen, args)
}

fn args_for_encoder(
    encoder: &str,
    quality: QualityPreset,
    target_bitrate_kbps: Option<u32>,
    for_smart_render: bool,
) -> Vec<String> {
    if for_smart_render && encoder == "libx264" {
        return vec![
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "17".into(),
            "-x264-params".into(),
            "stitchable=1".into(),
        ];
    }

    if let Some(kbps) = target_bitrate_kbps {
        let bv = format!("{kbps}k");
        let maxrate = format!("{}k", (kbps as f64 * 1.25).round() as u32);
        let bufsize = format!("{}k", kbps.saturating_mul(2));
        return match encoder {
            "libx264" => vec![
                "-preset".into(),
                "veryfast".into(),
                "-b:v".into(),
                bv,
                "-maxrate".into(),
                maxrate,
                "-bufsize".into(),
                bufsize,
            ],
            "libx265" => vec![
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
                "p4".into(),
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
                "-bufsize".into(),
                bufsize,
            ],
            "h264_mf" | "hevc_mf" => vec![
                "-rate_control".into(),
                "cbr".into(),
                "-b:v".into(),
                bv,
            ],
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
                "-bufsize".into(),
                bufsize,
            ],
            _ => vec!["-b:v".into(), bv],
        };
    }

    let cq = quality.hw_cq().to_string();
    let crf = quality.x264_crf().to_string();

    match encoder {
        "libx264" => {
            let preset = match quality {
                QualityPreset::Native => "fast",
                QualityPreset::High => "veryfast",
                QualityPreset::Medium => "superfast",
                QualityPreset::Low => "ultrafast",
            };
            vec!["-preset".into(), preset.into(), "-crf".into(), crf]
        }
        "libx265" => {
            let preset = match quality {
                QualityPreset::Native => "fast",
                QualityPreset::High => "veryfast",
                QualityPreset::Medium => "superfast",
                QualityPreset::Low => "ultrafast",
            };
            let hevc_crf = (quality.x264_crf() + 2).to_string();
            vec!["-preset".into(), preset.into(), "-crf".into(), hevc_crf]
        }
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => {
            let preset = match quality {
                QualityPreset::Native => "p5",
                QualityPreset::High => "p4",
                QualityPreset::Medium => "p3",
                QualityPreset::Low => "p2",
            };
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
        "h264_qsv" | "hevc_qsv" | "av1_qsv" => {
            let preset = match quality {
                QualityPreset::Native => "faster",
                QualityPreset::High | QualityPreset::Medium | QualityPreset::Low => "veryfast",
            };
            vec![
                "-preset".into(),
                preset.into(),
                "-global_quality".into(),
                cq,
            ]
        }
        "h264_amf" | "hevc_amf" | "av1_amf" => {
            let qmode = match quality {
                QualityPreset::Native | QualityPreset::High => "balanced",
                QualityPreset::Medium | QualityPreset::Low => "speed",
            };
            vec![
                "-quality".into(),
                qmode.into(),
                "-rc".into(),
                "cqp".into(),
                "-qp_i".into(),
                cq.clone(),
                "-qp_p".into(),
                cq,
            ]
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
                QualityPreset::Native => "4",
                QualityPreset::High => "5",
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
                QualityPreset::Native => ("6", "18"),
                QualityPreset::High => ("8", "24"),
                QualityPreset::Medium => ("9", "30"),
                QualityPreset::Low => ("10", "36"),
            };
            vec!["-preset".into(), preset.into(), "-crf".into(), av1_crf.into()]
        }
        _ => vec!["-crf".into(), crf],
    }
}
