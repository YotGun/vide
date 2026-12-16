use crate::time::Rational;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::UNIX_EPOCH;

/// Fingerprint for caching frame indexes and validating markers (Section 5.2 & 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileFingerprint {
    pub size: u64,
    pub modified_unix_secs: i64,
}

impl FileFingerprint {
    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        let size = meta.len();
        let modified_unix_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Ok(Self {
            size,
            modified_unix_secs,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoStreamInfo {
    pub index: usize,
    pub codec_name: String,
    pub profile: Option<String>,
    pub level: Option<i32>,
    pub width: u32,
    pub height: u32,
    pub pix_fmt: Option<String>,
    pub sample_aspect_ratio: Option<String>,
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    pub avg_frame_rate: Option<Rational>,
    pub r_frame_rate: Option<Rational>,
    pub time_base: Rational,
    pub start_time: Option<i64>,
    pub bit_rate: Option<u64>,
    pub rotation: i32,
    /// HDR10 static metadata, present for PQ sources that carry it.
    #[serde(default)]
    pub hdr10: Option<Hdr10Metadata>,
    /// Dolby Vision configuration record present (not preserved by re-encodes).
    #[serde(default)]
    pub dolby_vision: bool,
    /// Decoder reorder delay (ffprobe `has_b_frames`): 0 for streams without B-frames.
    #[serde(default)]
    pub has_b_frames: u32,
}

/// HDR10 static metadata in the textual form x265 accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hdr10Metadata {
    /// `G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)`: chromaticity in 0.00002 units, luminance in 0.0001 cd/m².
    pub master_display: Option<String>,
    /// `MaxCLL,MaxFALL` in cd/m².
    pub max_cll: Option<String>,
}

/// A non-audio/video/subtitle stream (timecode, telemetry, metadata tracks).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataStreamInfo {
    pub index: usize,
    pub codec_name: String,
    pub codec_tag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioStreamInfo {
    pub index: usize,
    pub codec_name: String,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub channel_layout: Option<String>,
    pub bit_rate: Option<u64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleStreamInfo {
    pub index: usize,
    pub codec_name: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamDetails {
    pub index: usize,
    pub kind: TrackKind,
    pub demux_id: Option<i64>,
    pub codec: String,
    pub profile: Option<String>,
    pub bitrate: Option<u64>,
    pub resolution: Option<(u32, u32)>,
    pub fps: Option<f64>,
    pub pixel_aspect: Option<String>,
    pub pixel_format: Option<String>,
    pub channels: Option<u32>,
    pub layout: Option<String>,
    pub sample_rate: Option<u32>,
    pub title: Option<String>,
    pub language: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
    pub cover: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaProbeInfo {
    #[serde(default)]
    pub streams: Vec<StreamDetails>,
    pub format_name: String,
    pub duration_us: Option<i64>,
    pub start_time_us: Option<i64>,
    pub bit_rate: Option<u64>,
    pub video: Option<VideoStreamInfo>,
    pub audio_streams: Vec<AudioStreamInfo>,
    pub subtitle_streams: Vec<SubtitleStreamInfo>,
    #[serde(default)]
    pub data_streams: Vec<DataStreamInfo>,
    pub is_vfr: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackInfo {
    #[serde(default)]
    pub ff_index: Option<usize>,
    #[serde(default)]
    pub demux_id: Option<i64>,
    #[serde(default)]
    pub external: bool,
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
    pub is_default: bool,
    pub is_forced: bool,
}

impl TrackInfo {
    pub fn display_label(&self) -> String {
        let mut parts = Vec::new();
        if let Some(title) = &self.title
            && !title.is_empty()
        {
            parts.push(title.clone());
        }
        if let Some(lang) = &self.lang
            && !lang.is_empty()
        {
            parts.push(lang.to_uppercase());
        }
        if let Some(codec) = &self.codec
            && !codec.is_empty()
        {
            parts.push(codec.to_uppercase());
        }
        if self.is_forced {
            parts.push("Forced".to_string());
        }
        if parts.is_empty() {
            format!("Track {}", self.id)
        } else {
            parts.join(" / ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterInfo {
    pub title: String,
    pub start_secs: f64,
}
