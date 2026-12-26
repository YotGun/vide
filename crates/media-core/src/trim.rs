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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Preset {
    High,
    #[default]
    Medium,
    Low,
    Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSettings {
    pub preset: Preset,
    /// Zero keeps all source frames. Otherwise this is an upper bound.
    pub fps: u32,
    /// Short edge in display orientation. Zero keeps source dimensions.
    pub resolution: u32,
    /// Decimal kilobytes, so a 10 MB upload limit means exactly 10,000,000 bytes.
    pub target_kb: u32,
    /// Encode on the graphics card, if it can.
    #[serde(default)]
    pub fast: bool,
}

impl Default for CustomSettings {
    fn default() -> Self {
        Self {
            preset: Preset::Medium,
            fps: 0,
            resolution: 0,
            target_kb: 10_000,
            fast: false,
        }
    }
}

impl CustomSettings {
    pub fn limit(self) -> Option<u64> {
        (self.preset == Preset::Target).then_some(u64::from(self.target_kb) * 1000)
    }

    pub fn dimensions(self, v: &crate::VideoStreamInfo) -> (u32, u32) {
        let (w, h) = if v.rotation.rem_euclid(180) == 90 {
            (v.height, v.width)
        } else {
            (v.width, v.height)
        };
        let scale = if self.resolution == 0 {
            1.0
        } else {
            (self.resolution as f64 / w.min(h).max(1) as f64).min(1.0)
        };
        let even = |x| ((x as f64 * scale).round() as u32 & !1).max(2);
        (even(w), even(h))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RequestedExportMode {
    /// Exact frame cut. Stream-copy, smart-render, or a full constant-quality re-encode.
    #[default]
    Native,
    Custom(CustomSettings),
    /// Palette-optimized animated GIF.
    Gif,
}

/// x264 CRF for re-encoded GOP edges and full fallbacks. Lower is higher quality.
pub const NATIVE_X264_CRF: u8 = 15;
/// x265 sits a couple of CRF points higher than x264 for similar visual quality.
pub const NATIVE_X265_CRF: u8 = 17;
pub const NATIVE_VP9_CRF: u8 = 19;
/// SVT-AV1 CRF. Preset 8 is the speed/quality balance used for full encodes.
pub const NATIVE_SVT_CRF: u8 = 18;
/// NVENC CQ and Intel ICQ. Lower is higher quality.
pub const NATIVE_HW_CQ: u8 = 16;
/// AMF CQP for H.264 and H.265: re-encoded recordings stay about as large as they were.
pub const NATIVE_AMF_CQP: u8 = 22;
/// AMF CQP for AV1, on its 0–255 scale.
pub const NATIVE_AMF_AV1_CQP: u8 = 64;
pub const NATIVE_MF_QUALITY: &str = "92";
/// Apple VideoToolbox constant quality (`-q:v`, 1–100, higher is better; Apple Silicon only).
/// Chosen so SSIM matches or beats x264 CRF 15 / x265 CRF 17 at a similar size.
pub const NATIVE_VT_H264_QUALITY: &str = "78";
pub const NATIVE_VT_HEVC_QUALITY: &str = "72";
/// Opus bitrate used only when the container cannot keep the original audio (WebM).
pub const NATIVE_AUDIO_BITRATE: &str = "256k";
/// Re-encoded bytes relative to the source packets of those same frames.
pub const NATIVE_REENCODE_SIZE_FACTOR: f64 = 1.08;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportOptions {
    pub requested_mode: RequestedExportMode,
    pub gif: GifSettings,
    pub output_path: PathBuf,
    /// MP4/MOV: cut exactly without re-encoding by copying whole GOPs and hiding the extra
    /// frames behind an edit list. Players that ignore edit lists show those frames.
    #[serde(default)]
    pub edit_list: bool,
    /// Let the GPU decode the source when frames have to be encoded again.
    #[serde(default)]
    pub hardware_decode: bool,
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
    /// A time just inside the keyframe that `start_frame` is decoded from. Re-encodes seek the
    /// input here and drop what comes before `seek_us` after decoding.
    #[serde(default)]
    pub keyframe_seek_us: i64,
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

/// One part of a joined export: where it comes from and where it lands in the output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpanPlan {
    /// First of this span's entries in [`ExportPlan::segments`].
    pub first_segment: usize,
    pub segments: usize,
    pub start_us: i64,
    pub end_us: i64,
    /// Presentation time of the span's first frame in the output.
    pub out_us: i64,
    pub frames: usize,
    pub verify_seek_us: [(i64, i64); 2],
    /// Half the shortest frame interval at either edge: the margin for landing on one frame.
    pub half_frame_us: i64,
    /// Last source frame's presentation time.
    pub last_us: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPlan {
    pub mode: ExportMode,
    pub segments: Vec<ExportSegment>,
    pub streams: Vec<StreamPlan>,
    pub container: String,
    pub video_encoder: Option<String>,
    pub encoder_args: Vec<String>,
    pub gif: GifSettings,
    pub expected_frame_count: usize,
    pub expected_duration_us: i64,
    pub estimated_size_bytes: u64,
    pub ui_label: String,
    pub probe: Option<MediaProbeInfo>,
    /// How to decode the first and last selected source frames, to compare them with the export:
    /// `(keyframe seek, target)` per frame, in µs of raw stream time. Decoding starts at the
    /// frame's keyframe (see [`ExportSegment::keyframe_seek_us`]) and drops what comes before the
    /// target, which is exact wherever the demuxer lands.
    pub verify_seek_us: [(i64, i64); 2],
    /// Edit-list copy: the copied GOPs hold `count` selected frames after `skip` leading ones
    /// (presentation order); the executor rewrites the MP4 edit list to show only those.
    #[serde(default)]
    pub edit_list: Option<(usize, usize)>,
    /// Joined export: the kept parts in order. Empty for an export of one selection.
    #[serde(default)]
    pub spans: Vec<SpanPlan>,
    /// See [`ExportOptions::hardware_decode`].
    #[serde(default)]
    pub hardware_decode: bool,
    /// MP4 or MOV to the same kind of file: the packets are read and laid out without FFmpeg.
    #[serde(default)]
    pub in_process: bool,
}

impl ExportPlan {
    pub fn formatted_estimated_size(&self) -> String {
        format_bytes_human(self.estimated_size_bytes)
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
