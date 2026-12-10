use crate::media::{FileFingerprint, MediaProbeInfo};
use crate::time::MediaTimestamp;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Exact reference to a frame in a media file's presentation index (Section 5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRef {
    pub index: usize,
    pub ts: MediaTimestamp,
}

/// Active trim selection for a file: inclusive `in_frame`, inclusive `out_frame`,
/// and exclusive end timestamp `out_exclusive` (`[pts_i, pts_(j+1))`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimSelection {
    pub source_path: PathBuf,
    pub fingerprint: FileFingerprint,
    pub in_frame: FrameRef,
    pub out_frame: FrameRef,
    pub out_exclusive: MediaTimestamp,
}

impl TrimSelection {
    pub fn frame_count(&self) -> usize {
        self.out_frame
            .index
            .saturating_sub(self.in_frame.index)
            .saturating_add(1)
    }

    pub fn duration_us(&self) -> i64 {
        (self.out_exclusive.to_micros() - self.in_frame.ts.to_micros()).max(0)
    }
}

/// Internal execution strategy chosen by the planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportMode {
    Copy,
    Smart,
    Full,
    Gif,
}

/// User-facing 3-mode export selector: Native, Custom, or GIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RequestedExportMode {
    /// Exact frame-accurate cut preserving original quality/format (Copy -> Smart -> Near-Native match).
    #[default]
    Native,
    /// Custom re-encode with quality preset, container, resolution, and audio options.
    Custom,
    /// High-quality palette-optimized animated GIF export.
    Gif,
}

/// Quality presets inside Custom mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum QualityPreset {
    Native,
    #[default]
    High,
    Medium,
    Low,
}

impl QualityPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }

    /// CRF value for libx264 (lower = higher quality).
    pub fn x264_crf(self) -> u8 {
        match self {
            Self::Native => 15,
            Self::High => 19,
            Self::Medium => 23,
            Self::Low => 28,
        }
    }

    /// Constant quality value for NVENC CQ, Intel ICQ, and AMF CQP.
    /// Lower is higher quality.
    pub fn hw_cq(self) -> u8 {
        match self {
            Self::Native => 16,
            Self::High => 20,
            Self::Medium => 25,
            Self::Low => 30,
        }
    }

    /// AMF QVBR quality level. Higher is higher quality (1 worst, 51 best).
    /// 23 is AMD's "barely visible artifacts" default; Native sits well above that.
    pub fn amf_qvbr_level(self) -> u8 {
        match self {
            Self::Native => 46,
            Self::High => 38,
            Self::Medium => 28,
            Self::Low => 20,
        }
    }

    /// AMF AV1 CQP index on the 0–255 scale (AVC/HEVC CQP uses [`Self::hw_cq`]).
    pub fn amf_av1_cqp(self) -> u8 {
        match self {
            Self::Native => 64,
            Self::High => 88,
            Self::Medium => 120,
            Self::Low => 156,
        }
    }

    pub fn audio_bitrate(self) -> &'static str {
        match self {
            Self::Native => "256k",
            Self::High => "192k",
            Self::Medium => "160k",
            Self::Low => "128k",
        }
    }
}

/// Target video codec selector for Custom exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VideoCodecChoice {
    #[default]
    Auto,
    H264,
    Hevc,
    Av1,
    Vp9,
}

impl VideoCodecChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::H264 => "H.264",
            Self::Hevc => "H.265",
            Self::Av1 => "AV1",
            Self::Vp9 => "VP9",
        }
    }

    pub fn codec_name(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::H264 => Some("h264"),
            Self::Hevc => Some("hevc"),
            Self::Av1 => Some("av1"),
            Self::Vp9 => Some("vp9"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ResolutionCap {
    #[default]
    Original,
    P1080,
    P720,
    P480,
}

impl ResolutionCap {
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        }
    }

    pub fn max_height(self) -> Option<u32> {
        match self {
            Self::Original => None,
            Self::P1080 => Some(1080),
            Self::P720 => Some(720),
            Self::P480 => Some(480),
        }
    }
}

/// Target frame rate selector for Custom exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FpsChoice {
    #[default]
    Source,
    Fps60,
    Fps30,
    Fps24,
}

impl FpsChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "SOURCE",
            Self::Fps60 => "60",
            Self::Fps30 => "30",
            Self::Fps24 => "24",
        }
    }

    pub fn fps(self) -> Option<u32> {
        match self {
            Self::Source => None,
            Self::Fps60 => Some(60),
            Self::Fps30 => Some(30),
            Self::Fps24 => Some(24),
        }
    }
}

/// Target video bitrate selector for Custom exports.
/// `Auto` leaves rate control to the encoder's constant-quality mode (CRF, CQ, QVBR, ICQ).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BitrateChoice {
    #[default]
    Auto,
    Mbps25,
    Mbps15,
    Mbps8,
    Mbps4,
    Mbps2,
}

impl BitrateChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Mbps25 => "25M",
            Self::Mbps15 => "15M",
            Self::Mbps8 => "8M",
            Self::Mbps4 => "4M",
            Self::Mbps2 => "2M",
        }
    }

    pub fn kbps(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Mbps25 => Some(25_000),
            Self::Mbps15 => Some(15_000),
            Self::Mbps8 => Some(8_000),
            Self::Mbps4 => Some(4_000),
            Self::Mbps2 => Some(2_000),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GifDither {
    #[default]
    FloydSteinberg,
    Sierra24a,
    Bayer,
    None,
}

impl GifDither {
    pub fn label(self) -> &'static str {
        match self {
            Self::FloydSteinberg => "Floyd",
            Self::Sierra24a => "Sierra",
            Self::Bayer => "Bayer",
            Self::None => "None",
        }
    }

    pub fn ffmpeg_arg(self) -> &'static str {
        match self {
            Self::FloydSteinberg => "floyd_steinberg",
            Self::Sierra24a => "sierra2_4a",
            Self::Bayer => "bayer:bayer_scale=3",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GifSettings {
    pub fps: u32,
    /// `None` keeps original width; `Some(w)` scales width to `min(iw, w)` preserving aspect ratio.
    pub max_width: Option<u32>,
    pub max_colors: u32,
    pub dither: GifDither,
    pub loop_forever: bool,
}

impl Default for GifSettings {
    fn default() -> Self {
        Self {
            fps: 15,
            max_width: Some(480),
            max_colors: 256,
            dither: GifDither::FloydSteinberg,
            loop_forever: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportOptions {
    pub requested_mode: RequestedExportMode,
    pub quality: QualityPreset,
    #[serde(default)]
    pub codec_override: VideoCodecChoice,
    pub resolution: ResolutionCap,
    #[serde(default)]
    pub fps: FpsChoice,
    #[serde(default)]
    pub bitrate: BitrateChoice,
    pub container_override: Option<String>,
    pub copy_audio: bool,
    pub gif: GifSettings,
    pub output_path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SegmentKind {
    Copy,
    Reencode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSegment {
    pub kind: SegmentKind,
    /// Inclusive first frame index in the source index.
    pub start_frame: usize,
    /// Exclusive end frame index in the source index.
    pub end_frame_exclusive: usize,
    /// Exact source PTS of start frame in microseconds.
    pub start_us: i64,
    /// Exact source PTS of exclusive end frame in microseconds.
    pub end_us: i64,
    /// Adjusted FFmpeg `-ss` value in microseconds (Section 6.6).
    pub seek_us: i64,
    /// Adjusted FFmpeg `-t` duration in microseconds (Section 6.6).
    pub duration_us: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamAction {
    Copy,
    Reencode { encoder: String },
    Drop { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamPlan {
    pub map_spec: String,
    pub kind: String,
    pub action: StreamAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanWarning {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPlan {
    pub mode: ExportMode,
    pub segments: Vec<ExportSegment>,
    pub streams: Vec<StreamPlan>,
    pub container: String,
    pub video_encoder: Option<String>,
    pub encoder_args: Vec<String>,
    pub quality: QualityPreset,
    pub resolution: ResolutionCap,
    #[serde(default)]
    pub target_fps: Option<u32>,
    #[serde(default)]
    pub target_bitrate_kbps: Option<u32>,
    pub gif: GifSettings,
    pub expected_frame_count: usize,
    pub expected_duration_us: i64,
    pub reencoded_duration_us: i64,
    pub estimated_size_bytes: u64,
    pub warnings: Vec<PlanWarning>,
    pub ui_label: String,
    pub probe: Option<MediaProbeInfo>,
}

impl ExportPlan {
    pub fn is_exact(&self) -> bool {
        true
    }

    pub fn formatted_estimated_size(&self) -> String {
        format_bytes_human(self.estimated_size_bytes)
    }

    /// Short rate-control token for the export sheet (`CRF 15`, `CQ 16`, `QVBR 46`, `8.0M`).
    pub fn rate_control_label(&self) -> Option<String> {
        if let Some(kbps) = self.target_bitrate_kbps {
            return Some(format!("{:.1}M", kbps as f64 / 1000.0));
        }
        let args = &self.encoder_args;
        let mut i = 0;
        while i < args.len() {
            let label = match args[i].as_str() {
                "-crf" => args.get(i + 1).map(|v| format!("CRF {v}")),
                "-cq" => args.get(i + 1).map(|v| format!("CQ {v}")),
                "-global_quality" => args.get(i + 1).map(|v| format!("ICQ {v}")),
                "-qvbr_quality_level" => args.get(i + 1).map(|v| format!("QVBR {v}")),
                "-qp_i" => args.get(i + 1).map(|v| format!("CQP {v}")),
                _ => None,
            };
            if label.is_some() {
                return label;
            }
            i += 1;
        }
        if args.iter().any(|a| a == "-rate_control")
            && let Some(pos) = args.iter().position(|a| a == "-quality")
        {
            return args.get(pos + 1).map(|v| format!("Q {v}"));
        }
        None
    }
}

pub fn format_bytes_human(bytes: u64) -> String {
    if bytes == 0 {
        return "—".to_string();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("~{:.2} GB", b / GB)
    } else if b >= MB {
        format!("~{:.1} MB", b / MB)
    } else if b >= KB {
        format!("~{:.0} KB", b / KB)
    } else {
        format!("~{bytes} B")
    }
}
