use media_core::{
    EncoderProfileTable, NATIVE_AMF_AV1_CQP, NATIVE_AMF_CQP, NATIVE_HW_CQ, NATIVE_MF_QUALITY,
    NATIVE_SVT_CRF, NATIVE_VP9_CRF, NATIVE_VT_H264_QUALITY, NATIVE_VT_HEVC_QUALITY,
    NATIVE_X264_CRF, NATIVE_X265_CRF, Preset,
};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Probe candidate hardware encoders with the rate-control arguments export will actually use.
///
/// A returned `h264_nvenc@legacy` means that the driver rejects the p1–p7 presets and needs
/// `medium`/`fast`. (Lists saved by older versions also carry `@qvbr` and `@cqp` on AMD encoders,
/// which mean nothing any more.)
pub fn detect_hardware_encoders(ffmpeg_path: &Path, table: &EncoderProfileTable) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    for enc in table.codecs.values().flat_map(|c| &c.hardware_priority) {
        if !names.contains(&enc.as_str()) {
            names.push(enc);
        }
    }
    // Vendors at the same time, but one encoder each: some drivers allow only
    // two sessions and would fail a third.
    let vendor = |name: &str| name.rsplit('_').next().unwrap_or_default().to_owned();
    let vendors: std::collections::BTreeSet<String> = names.iter().map(|n| vendor(n)).collect();
    let mut working: Vec<(usize, String)> = std::thread::scope(|scope| {
        let probes: Vec<_> = vendors
            .iter()
            .map(|v| {
                let names = names.iter().enumerate().filter(|(_, n)| vendor(n) == *v);
                scope.spawn(move || {
                    names
                        .filter_map(|(i, n)| Some((i, probe_encoder(ffmpeg_path, n)?)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        probes
            .into_iter()
            .flat_map(|p| p.join().unwrap_or_default())
            .collect()
    });
    working.sort_unstable();
    working.into_iter().map(|(_, name)| name).collect()
}

fn probe_encoder(ffmpeg_path: &Path, encoder: &str) -> Option<String> {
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

    let extra: &[&str] = if encoder.ends_with("_amf") {
        &[
            "-quality", "balanced", "-rc", "cqp", "-qp_i", "20", "-qp_p", "20",
        ]
    } else if encoder.ends_with("_qsv") {
        &["-preset", "veryfast", "-global_quality", "20"]
    } else if encoder.ends_with("_mf") {
        &["-rate_control", "quality", "-quality", "80"]
    } else if encoder.ends_with("_videotoolbox") {
        // Constant-quality mode only exists on Apple Silicon; Intel Macs fail this probe and
        // fall back to software rather than silently encoding at a default bitrate.
        &["-q:v", "70", "-allow_sw", "0"]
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

/// Pick the best encoder and its constant-quality arguments.
pub fn pick_encoder(
    table: &EncoderProfileTable,
    codec_name: &str,
    available_hw: &[String],
    for_smart_render: bool,
) -> (String, Vec<String>) {
    let cfg = table
        .config_for(codec_name)
        .or_else(|| table.config_for("h264"));

    let Some(cfg) = cfg else {
        return (
            "libx264".to_string(),
            args_for_encoder("libx264", for_smart_render, false),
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
    let args = args_for_encoder(&chosen, for_smart_render, legacy);
    (chosen, args)
}

/// Whether Custom exports offer the graphics card. Not on macOS: Apple's H.264 encoder does 195
/// frames of 1080p a second on an M1 Pro, whatever its settings, and x264 does 240 to 270.
pub const FAST_EXPORTS: bool = !cfg!(target_os = "macos");

/// The graphics card's H.264 encoder for a Fast Custom export, as it is listed in `available_hw`.
///
/// Not Media Foundation: it may well encode on the processor, only worse than x264. Not
/// VideoToolbox either, see [`FAST_EXPORTS`].
pub fn fast_encoder<'a>(
    table: &EncoderProfileTable,
    available_hw: &'a [String],
) -> Option<&'a str> {
    let wanted = &table.config_for("h264")?.hardware_priority;
    wanted
        .iter()
        .filter(|hw| !hw.ends_with("_mf") && !hw.ends_with("_videotoolbox"))
        .find_map(|hw| available_hw.iter().find(|e| hw_encoder_id(e) == hw))
        .map(String::as_str)
}

/// The encoder and its settings for a Custom export. `hardware` comes from [`fast_encoder`].
/// Without a preset's quality, a bitrate has to follow.
pub(crate) fn custom_encoder(hardware: Option<&str>, preset: Preset) -> (String, Vec<String>) {
    // The same picture at about the same size as x264's CRF.
    let q = |high: u8, medium: u8, low: u8| match preset {
        Preset::High => Some(high.to_string()),
        Preset::Medium => Some(medium.to_string()),
        Preset::Low => Some(low.to_string()),
        Preset::Target => None,
    };
    let tagged = hardware.unwrap_or("libx264");
    let encoder = hw_encoder_id(tagged);
    let mut args: Vec<&str> = Vec::new();
    let quality;
    if encoder.ends_with("_nvenc") {
        let legacy = tagged.ends_with("@legacy");
        args.extend([
            "-preset",
            if legacy { "medium" } else { "p4" },
            "-rc",
            "vbr",
        ]);
        quality = q(19, 25, 32);
        if let Some(q) = &quality {
            args.extend(["-cq", q, "-b:v", "0"]);
        }
    } else if encoder.ends_with("_amf") {
        quality = q(25, 31, 38);
        args.extend(["-quality", "balanced", "-rc"]);
        match &quality {
            Some(q) => args.extend(["cqp", "-qp_i", q, "-qp_p", q]),
            None => args.push("vbr_peak"),
        }
    } else if encoder.ends_with("_qsv") {
        quality = q(19, 25, 32);
        args.extend(["-preset", "veryfast"]);
        if let Some(q) = &quality {
            args.extend(["-global_quality", q]);
        }
    } else {
        quality = q(17, 23, 30);
        args.extend(["-preset", "veryfast"]);
        if let Some(q) = &quality {
            args.extend(["-crf", q]);
        }
    }
    let args = args.into_iter().map(String::from).collect();
    (encoder.to_owned(), args)
}

/// The software encoder to use after a hardware encoder failed.
pub fn degrade_encoder(
    table: &EncoderProfileTable,
    failed_encoder: &str,
) -> Option<(String, Vec<String>)> {
    let base = hw_encoder_id(failed_encoder);
    if !is_hardware_encoder(base) {
        return None;
    }
    let (encoder, args) = pick_encoder(table, codec_family(base), &[], false);
    (encoder != base).then_some((encoder, args))
}

fn args_for_encoder(encoder: &str, for_smart_render: bool, nvenc_legacy: bool) -> Vec<String> {
    if for_smart_render && encoder == "libx264" {
        return vec![
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            NATIVE_X264_CRF.to_string(),
            "-x264-params".into(),
            "stitchable=1".into(),
        ];
    }

    let cq = NATIVE_HW_CQ.to_string();
    let crf = NATIVE_X264_CRF.to_string();

    match encoder {
        "libx264" => vec!["-preset".into(), "veryfast".into(), "-crf".into(), crf],
        "libx265" => vec![
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            NATIVE_X265_CRF.to_string(),
        ],
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => {
            let preset = if nvenc_legacy { "medium" } else { "p4" };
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
        // Constant QP. AMD's quality-targeted modes look ahead: that needs a second to start, holds
        // on to so many pictures that the decoder silently skips some, and can hang the driver.
        // They were also worse at the same size.
        "h264_amf" | "hevc_amf" | "av1_amf" => {
            let q = if encoder == "av1_amf" {
                NATIVE_AMF_AV1_CQP
            } else {
                NATIVE_AMF_CQP
            }
            .to_string();
            vec![
                "-quality".into(),
                "balanced".into(),
                "-rc".into(),
                "cqp".into(),
                "-qp_i".into(),
                q.clone(),
                "-qp_p".into(),
                q,
            ]
        }
        "h264_videotoolbox" | "hevc_videotoolbox" => vec![
            "-q:v".into(),
            if encoder == "h264_videotoolbox" {
                NATIVE_VT_H264_QUALITY
            } else {
                NATIVE_VT_HEVC_QUALITY
            }
            .into(),
            "-allow_sw".into(),
            "0".into(),
        ],
        "h264_mf" | "hevc_mf" => vec![
            "-rate_control".into(),
            "quality".into(),
            "-quality".into(),
            NATIVE_MF_QUALITY.into(),
        ],
        "libvpx-vp9" => vec![
            "-crf".into(),
            NATIVE_VP9_CRF.to_string(),
            "-b:v".into(),
            "0".into(),
            "-deadline".into(),
            "good".into(),
            "-cpu-used".into(),
            "5".into(),
            "-row-mt".into(),
            "1".into(),
        ],
        "libsvtav1" => vec![
            "-preset".into(),
            if for_smart_render { "10" } else { "8" }.into(),
            "-crf".into(),
            NATIVE_SVT_CRF.to_string(),
        ],
        _ => vec!["-crf".into(), crf],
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
    fn software_encode_is_constant_quality() {
        let (enc, args) = pick_encoder(&table(), "h264", &[], false);
        assert_eq!(enc, "libx264");
        assert_eq!(pair(&args, "-crf"), Some("15"));
        assert_eq!(pair(&args, "-preset"), Some("veryfast"));
        assert!(pair(&args, "-b:v").is_none());
    }

    #[test]
    fn nvenc_cq_is_uncapped() {
        let (enc, args) = pick_encoder(&table(), "h264", &["h264_nvenc".into()], false);
        assert_eq!(enc, "h264_nvenc");
        assert_eq!(pair(&args, "-cq"), Some("16"));
        assert_eq!(pair(&args, "-b:v"), Some("0"));
        assert_eq!(pair(&args, "-preset"), Some("p4"));
    }

    #[test]
    fn videotoolbox_uses_constant_quality_without_software_fallback() {
        let (enc, args) = pick_encoder(&table(), "h264", &["h264_videotoolbox".into()], false);
        assert_eq!(enc, "h264_videotoolbox");
        assert_eq!(pair(&args, "-q:v"), Some("78"));
        assert_eq!(pair(&args, "-allow_sw"), Some("0"));
        let (enc, args) = pick_encoder(&table(), "hevc", &["hevc_videotoolbox".into()], false);
        assert_eq!(enc, "hevc_videotoolbox");
        assert_eq!(pair(&args, "-q:v"), Some("72"));
        // A VideoToolbox failure degrades to software, like every other hardware encoder.
        let (fallback, _) = degrade_encoder(&table(), "h264_videotoolbox").unwrap();
        assert_eq!(fallback, "libx264");
    }

    #[test]
    fn legacy_nvenc_uses_named_presets() {
        let (_enc, args) = pick_encoder(&table(), "h264", &["h264_nvenc@legacy".into()], false);
        assert_eq!(pair(&args, "-preset"), Some("medium"));
        assert_eq!(pair(&args, "-cq"), Some("16"));
    }

    #[test]
    fn amf_uses_constant_qp_and_falls_back_to_software() {
        // The second name is how older versions saved it.
        for name in ["h264_amf", "h264_amf@qvbr"] {
            let (enc, args) = pick_encoder(&table(), "h264", &[name.into()], false);
            assert_eq!(enc, "h264_amf");
            assert_eq!(pair(&args, "-rc"), Some("cqp"));
            assert_eq!(pair(&args, "-qp_i"), Some("22"));
        }
        let (enc, args) = pick_encoder(&table(), "av1", &["av1_amf".into()], true);
        assert_eq!(enc, "av1_amf");
        assert_eq!(pair(&args, "-qp_p"), Some("64"));

        let (software, args) = degrade_encoder(&table(), "h264_amf").expect("software");
        assert_eq!(software, "libx264");
        assert_eq!(pair(&args, "-crf"), Some("15"));
        assert!(degrade_encoder(&table(), "libx264").is_none());
    }

    #[test]
    fn fast_exports_take_the_card_and_never_media_foundation() {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let found = list(&["hevc_amf", "h264_mf", "h264_qsv", "h264_nvenc@legacy"]);
        assert_eq!(fast_encoder(&table(), &found), Some("h264_nvenc@legacy"));
        assert_eq!(
            fast_encoder(&table(), &list(&["h264_videotoolbox", "h264_mf"])),
            None
        );

        let (encoder, args) = custom_encoder(Some("h264_nvenc@legacy"), Preset::Medium);
        assert_eq!(encoder, "h264_nvenc");
        assert_eq!(pair(&args, "-preset"), Some("medium"));
        assert_eq!(pair(&args, "-b:v"), Some("0"));
        for hw in ["h264_nvenc", "h264_amf", "h264_qsv"] {
            let (encoder, args) = custom_encoder(Some(hw), Preset::Target);
            assert_eq!(encoder, hw);
            // The bitrate that follows would be ignored or refused next to a quality.
            for quality in ["-cq", "-qp_i", "-global_quality", "-b:v"] {
                assert!(pair(&args, quality).is_none(), "{hw} {quality}");
            }
        }
        let (encoder, args) = custom_encoder(None, Preset::Low);
        assert_eq!(
            (encoder.as_str(), pair(&args, "-crf")),
            ("libx264", Some("30"))
        );
    }

    #[test]
    fn smart_render_stays_on_stitchable_x264() {
        let (enc, args) = pick_encoder(
            &table(),
            "h264",
            &["h264_nvenc".into(), "h264_amf@qvbr".into()],
            true,
        );
        assert_eq!(enc, "libx264");
        assert_eq!(pair(&args, "-crf"), Some("15"));
        assert_eq!(pair(&args, "-x264-params"), Some("stitchable=1"));
    }
}
