use media_core::{
    AudioStreamInfo, FrameEntry, FrameIndex, MediaProbeInfo, Rational, SubtitleStreamInfo,
    VideoStreamInfo,
};
use serde::Deserialize;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use thiserror::Error;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("failed to spawn ffprobe: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("ffprobe failed: {0}")]
    ProbeFailed(String),
    #[error("invalid probe output: {0}")]
    Parse(String),
    #[error("indexing cancelled")]
    Cancelled,
}

fn configure_cmd(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
}

/// Sanitize a path passed to `-i` so it can never be mistaken for an option (Section 12).
pub fn safe_input_arg(path: &Path) -> std::ffi::OsString {
    let s = path.as_os_str();
    if let Some(text) = s.to_str()
        && text.starts_with('-')
    {
        let mut prefixed = std::ffi::OsString::from("./");
        prefixed.push(s);
        return prefixed;
    }
    s.to_os_string()
}

struct ParsedPacket {
    entry: FrameEntry,
    pts_missing: bool,
    dts_differs: bool,
}

/// ffprobe keeps its usual packet field order and ignores the order in
/// `-show_entries`. That order is `pts,dts,duration,size,flags`.
fn parse_packet_csv(rest: &str) -> Option<ParsedPacket> {
    let mut cols = rest.split(',');
    let pts_s = cols.next().unwrap_or("").trim();
    let dts_s = cols.next().unwrap_or("").trim();
    let dur_s = cols.next().unwrap_or("").trim();
    let fourth = cols.next().unwrap_or("").trim();
    let fifth = cols.next().unwrap_or("").trim();
    let (size_s, flags_s) = if is_packet_flags(fourth) && !is_packet_flags(fifth) {
        (fifth, fourth)
    } else {
        (fourth, fifth)
    };

    let pts = parse_i64_field(pts_s);
    let dts = parse_i64_field(dts_s);
    let pts_missing = pts.is_none();
    let Some(pts) = pts.or(dts) else {
        return None;
    };
    Some(ParsedPacket {
        entry: FrameEntry {
            pts,
            duration: parse_i64_field(dur_s).filter(|&d| d > 0),
            keyframe: flags_s.contains('K'),
            size: parse_size_field(size_s),
        },
        pts_missing,
        dts_differs: dts.is_some_and(|d| d != pts),
    })
}

fn is_packet_flags(value: &str) -> bool {
    let value = value.trim_matches('"');
    !value.is_empty()
        && value.len() <= 8
        && value.chars().all(|c| matches!(c, 'K' | 'D' | 'C' | '_'))
        && value.contains('_')
}

fn parse_i64_field(value: &str) -> Option<i64> {
    let value = value.trim_matches('"');
    if value.is_empty() || value.eq_ignore_ascii_case("N/A") {
        None
    } else {
        value.parse().ok()
    }
}

fn parse_size_field(value: &str) -> u32 {
    let value = value.trim().trim_matches('"');
    if let Ok(n) = value.parse::<u32>() {
        return n;
    }
    let digits: String = value
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().unwrap_or(0)
}

/// Stream-parse all video packet timestamps using `ffprobe` (Design Doc Section 5.2).
/// Never loads the full stdout into memory and supports cooperative cancellation.
pub fn build_frame_index(
    ffprobe_path: &Path,
    input: &Path,
    cancel: &AtomicBool,
) -> Result<FrameIndex, IndexError> {
    let mut cmd = Command::new(ffprobe_path);
    configure_cmd(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=time_base,start_time:packet=pts,dts,duration,flags,size",
        "-of",
        "csv=p=1",
        "-i",
    ])
    .arg(safe_input_arg(input))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| IndexError::ProbeFailed("missing stdout pipe".into()))?;

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut entries: Vec<FrameEntry> = Vec::new();
    let mut time_base: Option<Rational> = None;
    let mut start_time: Option<i64> = None;
    let mut has_reordering = false;
    let mut missing_pts_count = 0usize;
    let mut total_packets = 0usize;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(IndexError::Cancelled);
        }
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("packet,") {
            total_packets += 1;
            if let Some(parsed) = parse_packet_csv(rest) {
                if parsed.pts_missing {
                    missing_pts_count += 1;
                }
                if parsed.dts_differs {
                    has_reordering = true;
                }
                entries.push(parsed.entry);
            } else {
                missing_pts_count += 1;
            }
        } else if let Some(rest) = trimmed.strip_prefix("stream,") {
            let mut cols = rest.split(',');
            if let Some(tb_s) = cols.next()
                && let Some(tb) = Rational::parse_str(tb_s)
            {
                time_base = Some(tb);
            }
            if let Some(st_s) = cols.next() {
                start_time = st_s.trim().parse::<i64>().ok();
            }
        }
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(IndexError::ProbeFailed(stderr.trim().to_string()));
    }

    // Sort into presentation order (pts ascending).
    entries.sort_by_key(|e| e.pts);

    // Detect duplicate PTS (can happen in field-encoded / interlaced / broken streams).
    let mut duplicate_pts = 0usize;
    for w in entries.windows(2) {
        if w[0].pts == w[1].pts {
            duplicate_pts += 1;
        }
    }

    let tb = time_base.unwrap_or(Rational::MICROS);
    let reliable =
        !entries.is_empty() && missing_pts_count == 0 && duplicate_pts == 0 && total_packets > 0;

    Ok(FrameIndex {
        time_base: tb,
        start_time,
        entries,
        has_reordering,
        reliable,
        version: 3,
    })
}

/// Probe container and stream metadata via `ffprobe -of json`.
pub fn probe_media(ffprobe_path: &Path, input: &Path) -> Result<MediaProbeInfo, IndexError> {
    let mut cmd = Command::new(ffprobe_path);
    configure_cmd(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
        "-i",
    ])
    .arg(safe_input_arg(input))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(IndexError::ProbeFailed(stderr.trim().to_string()));
    }

    let raw: RawProbeOutput =
        serde_json::from_slice(&output.stdout).map_err(|e| IndexError::Parse(e.to_string()))?;

    let format_name = raw
        .format
        .as_ref()
        .and_then(|f| f.format_name.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let duration_us = raw
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d >= 0.0)
        .map(|s| (s * 1_000_000.0).round() as i64);
    let start_time_us = raw
        .format
        .as_ref()
        .and_then(|f| f.start_time.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|d| d.is_finite())
        .map(|s| (s * 1_000_000.0).round() as i64);
    let bit_rate = raw
        .format
        .as_ref()
        .and_then(|f| f.bit_rate.as_deref())
        .and_then(|s| s.parse::<u64>().ok());

    let mut video: Option<VideoStreamInfo> = None;
    let mut audio_streams = Vec::new();
    let mut subtitle_streams = Vec::new();
    let mut is_vfr = false;

    for s in raw.streams.unwrap_or_default() {
        let codec_type = s.codec_type.as_deref().unwrap_or("");
        let codec_name = s.codec_name.clone().unwrap_or_else(|| "unknown".into());
        let is_default = s.disposition.as_ref().and_then(|d| d.default).unwrap_or(0) != 0;
        let is_forced = s.disposition.as_ref().and_then(|d| d.forced).unwrap_or(0) != 0;
        let language = s.tags.as_ref().and_then(|t| t.language.clone());
        let title = s.tags.as_ref().and_then(|t| t.title.clone());

        match codec_type {
            "video" if video.is_none() => {
                // Skip attached cover art pictures (mjpeg/png with attached_pic disposition)
                let attached = s
                    .disposition
                    .as_ref()
                    .and_then(|d| d.attached_pic)
                    .unwrap_or(0)
                    != 0;
                if attached {
                    continue;
                }
                let avg_fr = s
                    .avg_frame_rate
                    .as_deref()
                    .and_then(Rational::parse_str)
                    .filter(|r| r.num > 0 && r.den > 0);
                let r_fr = s
                    .r_frame_rate
                    .as_deref()
                    .and_then(Rational::parse_str)
                    .filter(|r| r.num > 0 && r.den > 0);
                if let (Some(a), Some(r)) = (avg_fr, r_fr) {
                    let ratio = (a.as_f64() - r.as_f64()).abs() / r.as_f64().max(1.0);
                    if ratio > 0.02 {
                        is_vfr = true;
                    }
                }
                let tb = s
                    .time_base
                    .as_deref()
                    .and_then(Rational::parse_str)
                    .unwrap_or(Rational::MICROS);
                let rotation = s
                    .side_data_list
                    .as_ref()
                    .and_then(|list| list.iter().find_map(|sd| sd.rotation))
                    .or_else(|| {
                        s.tags
                            .as_ref()
                            .and_then(|t| t.rotate.as_deref())
                            .and_then(|r| r.parse::<i32>().ok())
                    })
                    .unwrap_or(0);

                video = Some(VideoStreamInfo {
                    index: s.index.unwrap_or(0),
                    codec_name,
                    profile: s.profile,
                    level: s.level,
                    width: s.width.unwrap_or(0),
                    height: s.height.unwrap_or(0),
                    pix_fmt: s.pix_fmt,
                    sample_aspect_ratio: s.sample_aspect_ratio,
                    color_primaries: s.color_primaries,
                    color_transfer: s.color_transfer,
                    color_space: s.color_space,
                    color_range: s.color_range,
                    avg_frame_rate: avg_fr,
                    r_frame_rate: r_fr,
                    time_base: tb,
                    start_time: s.start_pts,
                    bit_rate: s.bit_rate.as_deref().and_then(|b| b.parse().ok()),
                    rotation,
                });
            }
            "audio" => {
                audio_streams.push(AudioStreamInfo {
                    index: s.index.unwrap_or(0),
                    codec_name,
                    sample_rate: s.sample_rate.as_deref().and_then(|r| r.parse().ok()),
                    channels: s.channels,
                    channel_layout: s.channel_layout,
                    bit_rate: s.bit_rate.as_deref().and_then(|b| b.parse().ok()),
                    language,
                    title,
                    is_default,
                });
            }
            "subtitle" => {
                subtitle_streams.push(SubtitleStreamInfo {
                    index: s.index.unwrap_or(0),
                    codec_name,
                    language,
                    title,
                    is_default,
                    is_forced,
                });
            }
            _ => {}
        }
    }

    Ok(MediaProbeInfo {
        format_name,
        duration_us,
        start_time_us,
        bit_rate,
        video,
        audio_streams,
        subtitle_streams,
        is_vfr,
    })
}

/// Count video packets in a file (used for Section 6.7 post-export verification).
pub fn count_video_packets(ffprobe_path: &Path, input: &Path) -> Result<usize, IndexError> {
    let mut cmd = Command::new(ffprobe_path);
    configure_cmd(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "packet=pts",
        "-of",
        "csv=p=0",
        "-i",
    ])
    .arg(safe_input_arg(input))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(IndexError::ProbeFailed(stderr.trim().to_string()));
    }
    let count = output
        .stdout
        .split(|&b| b == b'\n')
        .filter(|line| !line.iter().all(|b| b.is_ascii_whitespace()))
        .count();
    Ok(count)
}

#[derive(Deserialize)]
struct RawProbeOutput {
    format: Option<RawFormat>,
    streams: Option<Vec<RawStream>>,
}

#[derive(Deserialize)]
struct RawFormat {
    format_name: Option<String>,
    duration: Option<String>,
    start_time: Option<String>,
    bit_rate: Option<String>,
}

#[derive(Deserialize)]
struct RawStream {
    index: Option<usize>,
    codec_type: Option<String>,
    codec_name: Option<String>,
    profile: Option<String>,
    level: Option<i32>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    sample_aspect_ratio: Option<String>,
    color_primaries: Option<String>,
    color_transfer: Option<String>,
    color_space: Option<String>,
    color_range: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    time_base: Option<String>,
    start_pts: Option<i64>,
    bit_rate: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    channel_layout: Option<String>,
    disposition: Option<RawDisposition>,
    tags: Option<RawTags>,
    side_data_list: Option<Vec<RawSideData>>,
}

#[derive(Deserialize)]
struct RawDisposition {
    default: Option<i32>,
    forced: Option<i32>,
    attached_pic: Option<i32>,
}

#[derive(Deserialize)]
struct RawTags {
    language: Option<String>,
    title: Option<String>,
    rotate: Option<String>,
}

#[derive(Deserialize)]
struct RawSideData {
    rotation: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_csv_reads_size_then_flags() {
        let parsed = parse_packet_csv("0,0,512,1000,K__").expect("packet");
        assert!(parsed.entry.keyframe);
        assert_eq!(parsed.entry.size, 1000);
        assert_eq!(parsed.entry.pts, 0);
        assert!(!parsed.pts_missing);

        let delta = parse_packet_csv("3600,0,512,800,_").expect("delta");
        assert!(!delta.entry.keyframe);
        assert_eq!(delta.entry.size, 800);
        assert!(delta.dts_differs);
    }

    #[test]
    fn packet_csv_still_reads_flags_before_size() {
        let parsed = parse_packet_csv("0,0,512,K_,2048").expect("packet");
        assert!(parsed.entry.keyframe);
        assert_eq!(parsed.entry.size, 2048);
    }
}
