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
            "color=c=black:s=256x256:r=30:d=0.1",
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

/// Pick the best encoder and tuned arguments for `codec_name` and `QualityPreset`.
pub fn pick_encoder(
    table: &EncoderProfileTable,
    codec_name: &str,
    available_hw: &[String],
    quality: QualityPreset,
    for_smart_render: bool,
) -> (String, Vec<String>) {
    let cfg = table
        .config_for(codec_name)
        .or_else(|| table.config_for("h264"));

    let Some(cfg) = cfg else {
        return (
            "libx264".to_string(),
            args_for_encoder("libx264", quality, for_smart_render),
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

    let args = args_for_encoder(&chosen, quality, for_smart_render);
    (chosen, args)
}

fn args_for_encoder(encoder: &str, quality: QualityPreset, for_smart_render: bool) -> Vec<String> {
    if for_smart_render && encoder == "libx264" {
        return vec![
            "-preset".into(),
            "fast".into(),
            "-crf".into(),
            "17".into(),
            "-x264-params".into(),
            "stitchable=1".into(),
        ];
    }

    let cq = quality.hw_cq().to_string();
    let crf = quality.x264_crf().to_string();

    match encoder {
        "libx264" => {
            let preset = match quality {
                QualityPreset::Native => "slow",
                QualityPreset::High => "medium",
                QualityPreset::Medium => "fast",
                QualityPreset::Low => "veryfast",
            };
            vec!["-preset".into(), preset.into(), "-crf".into(), crf]
        }
        "libx265" => {
            let preset = match quality {
                QualityPreset::Native => "medium",
                QualityPreset::High => "fast",
                QualityPreset::Medium => "veryfast",
                QualityPreset::Low => "ultrafast",
            };
            let hevc_crf = (quality.x264_crf() + 2).to_string();
            vec!["-preset".into(), preset.into(), "-crf".into(), hevc_crf]
        }
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => {
            let preset = match quality {
                QualityPreset::Native => "p6",
                QualityPreset::High => "p5",
                QualityPreset::Medium => "p4",
                QualityPreset::Low => "p3",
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
            vec![
                "-preset".into(),
                "medium".into(),
                "-global_quality".into(),
                cq,
            ]
        }
        "h264_amf" | "hevc_amf" | "av1_amf" => {
            vec![
                "-quality".into(),
                "balanced".into(),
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
            vec![
                "-crf".into(),
                vp9_crf,
                "-b:v".into(),
                "0".into(),
                "-deadline".into(),
                "good".into(),
                "-cpu-used".into(),
                "3".into(),
            ]
        }
        "libsvtav1" => {
            let av1_crf = match quality {
                QualityPreset::Native => "18",
                QualityPreset::High => "24",
                QualityPreset::Medium => "30",
                QualityPreset::Low => "36",
            };
            vec!["-preset".into(), "6".into(), "-crf".into(), av1_crf.into()]
        }
        _ => vec!["-crf".into(), crf],
    }
}
