pub mod bitstream;
pub mod mkv;
pub mod mp4;
pub mod mp4_cut;
use media_core::{
    AudioStreamInfo, DataStreamInfo, FrameEntry, FrameIndex, Hdr10Metadata, MediaProbeInfo,
    Rational, SubtitleStreamInfo, VideoStreamInfo,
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

#[cfg_attr(not(windows), allow(unused_variables))]
fn configure_cmd(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
}

fn run_cmd_cancellable(
    cmd: &mut Command,
    cancel: &AtomicBool,
) -> Result<std::process::Output, IndexError> {
    if cancel.load(Ordering::Acquire) {
        return Err(IndexError::Cancelled);
    }
    let mut child = cmd.spawn()?;
    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut out, &mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = std::io::Read::read(&mut err, &mut chunk) {
                if n == 0 {
                    break;
                }
                if buf.len() < 256 * 1024 {
                    let take = n.min(256 * 1024 - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            buf
        })
    });
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(IndexError::Cancelled);
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
    };
    if cancel.load(Ordering::Acquire) {
        return Err(IndexError::Cancelled);
    }
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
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
    discard: bool,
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
    let pts = pts.or(dts)?;
    Some(ParsedPacket {
        entry: FrameEntry {
            pts,
            duration: parse_i64_field(dur_s).filter(|&d| d > 0),
            keyframe: flags_s.contains('K'),
            size: parse_size_field(size_s),
        },
        pts_missing,
        discard: flags_s.contains('D'),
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
    let digits: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

/// Build the frame index of the first video stream.
///
/// MP4/MOV files are read from their header in milliseconds (see `mp4`) and Matroska/WebM
/// from their block headers (see `mkv`). Everything else, and any file those don't fully
/// understand, goes through ffprobe.
pub fn build_frame_index(
    ffprobe_path: &Path,
    input: &Path,
    cancel: &AtomicBool,
) -> Result<FrameIndex, IndexError> {
    if let Some(idx) =
        mp4::index_from_header(input).or_else(|| mkv::index_from_blocks(input, cancel))
    {
        return Ok(idx);
    }
    build_frame_index_ffprobe(ffprobe_path, input, cancel)
}

/// Stream-parse all video packet timestamps using `ffprobe` (Design Doc Section 5.2).
/// Never loads the full stdout into memory and supports cooperative cancellation.
pub fn build_frame_index_ffprobe(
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
        // start_pts is in stream time-base units (start_time is seconds).
        "stream=time_base,start_pts:packet=pts,dts,duration,flags,size",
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
    let mut last_pts = i64::MIN;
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
                // Packets come in decode order. Decode times say less: an encoder can put them all
                // a few frames early without reordering anything.
                has_reordering |= parsed.entry.pts < last_pts;
                last_pts = parsed.entry.pts;
                // Packets an edit list hides are decoded but never shown: not frames.
                if !parsed.discard {
                    entries.push(parsed.entry);
                }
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
        version: media_core::FRAME_INDEX_VERSION,
    })
}

/// Probe container and stream metadata via `ffprobe -of json`.
pub fn probe_media(ffprobe_path: &Path, input: &Path) -> Result<MediaProbeInfo, IndexError> {
    probe_media_cancellable(ffprobe_path, input, &AtomicBool::new(false))
}

/// Probe container and stream metadata via `ffprobe -of json`, aborting promptly on `cancel`.
pub fn probe_media_cancellable(
    ffprobe_path: &Path,
    input: &Path,
    cancel: &AtomicBool,
) -> Result<MediaProbeInfo, IndexError> {
    probe_with_counts(ffprobe_path, input, cancel).map(|(info, _)| info)
}

/// What the container says about its main video stream on top of [`MediaProbeInfo`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VideoCounts {
    pub duration_us: Option<i64>,
    pub frames: Option<usize>,
}

/// Seconds, or Matroska's `HH:MM:SS.fraction`.
fn parse_duration_secs(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(v) = s.parse::<f64>() {
        return Some(v);
    }
    let mut parts = s.split(':');
    let (h, m, sec) = (parts.next()?, parts.next()?, parts.next()?);
    Some(
        h.parse::<f64>().ok()? * 3600.0
            + m.parse::<f64>().ok()? * 60.0
            + sec.parse::<f64>().ok()?,
    )
}

/// [`probe_media_cancellable`] and the video stream's own length and frame count, from one
/// ffprobe run.
pub fn probe_with_counts(
    ffprobe_path: &Path,
    input: &Path,
    cancel: &AtomicBool,
) -> Result<(MediaProbeInfo, VideoCounts), IndexError> {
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

    let output = run_cmd_cancellable(&mut cmd, cancel)?;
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
    let mut data_streams = Vec::new();
    let mut is_vfr = false;
    let mut counts = VideoCounts::default();

    let mut streams = vec![];
    for s in raw.streams.unwrap_or_default() {
        let codec_type = s.codec_type.as_deref().unwrap_or("");
        let codec_name = s.codec_name.clone().unwrap_or_else(|| "unknown".into());
        let is_default = s.disposition.as_ref().and_then(|d| d.default).unwrap_or(0) != 0;
        let is_forced = s.disposition.as_ref().and_then(|d| d.forced).unwrap_or(0) != 0;
        let language = s.tags.as_ref().and_then(|t| t.language.clone());
        let title = s.tags.as_ref().and_then(|t| t.title.clone());

        // Retain all playable streams for diagnostics, including alternate video tracks.
        use media_core::TrackKind;
        let kind = match codec_type {
            "video" => Some(TrackKind::Video),
            "audio" => Some(TrackKind::Audio),
            "subtitle" => Some(TrackKind::Subtitle),
            _ => None,
        };
        if let (Some(kind), Some(index)) = (kind, s.index) {
            let fps = [s.avg_frame_rate.as_deref(), s.r_frame_rate.as_deref()]
                .into_iter()
                .flatten()
                .filter_map(Rational::parse_str)
                .find(|r| r.num > 0 && r.den > 0)
                .map(|r| r.as_f64());
            streams.push(media_core::media::StreamDetails {
                index,
                kind,
                demux_id: s.id.as_deref().and_then(|id| match id.strip_prefix("0x") {
                    Some(hex) => i64::from_str_radix(hex, 16).ok(),
                    None => id.parse().ok(),
                }),
                codec: s.codec_long_name.unwrap_or_else(|| codec_name.clone()),
                profile: s.profile.clone(),
                bitrate: s.bit_rate.as_deref().and_then(|v| v.parse().ok()),
                resolution: s.width.zip(s.height),
                fps,
                pixel_aspect: s.sample_aspect_ratio.clone(),
                pixel_format: s.pix_fmt.clone(),
                channels: s.channels,
                layout: s.channel_layout.clone(),
                sample_rate: s.sample_rate.as_deref().and_then(|v| v.parse().ok()),
                title: title.clone(),
                language: language.clone(),
                is_default,
                is_forced,
                cover: s.disposition.as_ref().and_then(|d| d.attached_pic) == Some(1),
            });
        }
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
                let tag = s.tags.as_ref().and_then(|t| t.duration.as_deref());
                counts = VideoCounts {
                    duration_us: [s.duration.as_deref(), tag]
                        .into_iter()
                        .flatten()
                        .filter_map(parse_duration_secs)
                        .find(|s| s.is_finite() && *s > 0.0)
                        .map(|secs| (secs * 1_000_000.0).round() as i64),
                    frames: s
                        .nb_frames
                        .as_deref()
                        .and_then(|n| n.parse().ok())
                        .filter(|&n| n > 0),
                };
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

                let side = s.side_data_list.as_deref().unwrap_or(&[]);
                let dolby_vision = side.iter().any(|sd| {
                    sd.side_data_type
                        .as_deref()
                        .is_some_and(|t| t.contains("DOVI"))
                });
                let is_pq = s.color_transfer.as_deref() == Some("smpte2084");
                let mut hdr10 = hdr10_from_side_data(side);
                if is_pq && hdr10.is_none() {
                    // HEVC usually carries it in SEI messages: read the first frame's side data.
                    hdr10 = probe_first_frame_hdr10(ffprobe_path, input, cancel)?;
                }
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
                    hdr10,
                    dolby_vision,
                    has_b_frames: s.has_b_frames.unwrap_or(0),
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
            "data" => {
                data_streams.push(DataStreamInfo {
                    index: s.index.unwrap_or(0),
                    codec_name,
                    codec_tag: s.codec_tag_string.clone().unwrap_or_default(),
                });
            }
            _ => {}
        }
    }

    let info = MediaProbeInfo {
        streams,
        format_name,
        duration_us,
        start_time_us,
        bit_rate,
        video,
        audio_streams,
        subtitle_streams,
        data_streams,
        is_vfr,
    };
    Ok((info, counts))
}

/// Count video packets in a file (used for Section 6.7 post-export verification).
pub fn count_video_packets(ffprobe_path: &Path, input: &Path) -> Result<usize, IndexError> {
    count_video_packets_cancellable(ffprobe_path, input, &AtomicBool::new(false))
}

/// Count the frames a player shows, killing `ffprobe` promptly if `cancel` is set: every video
/// packet except the ones an edit list hides. Nothing is decoded.
pub fn count_video_packets_cancellable(
    ffprobe_path: &Path,
    input: &Path,
    cancel: &AtomicBool,
) -> Result<usize, IndexError> {
    if cancel.load(Ordering::Acquire) {
        return Err(IndexError::Cancelled);
    }
    let mut cmd = Command::new(ffprobe_path);
    configure_cmd(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "packet=flags",
        "-of",
        "csv=p=0",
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
    let stderr = child.stderr.take();
    let count_handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        let mut count = 0usize;
        while let Ok(n) = reader.read_until(b'\n', &mut line) {
            if n == 0 {
                break;
            }
            // The flags come first; side data may follow on the same line or on its own.
            let first = String::from_utf8_lossy(&line);
            let flags = first.split(',').next().unwrap_or("").trim();
            if is_packet_flags(flags) && !flags.contains('D') {
                count += 1;
            }
            line.clear();
        }
        count
    });
    let stderr_handle = stderr.map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(n) = std::io::Read::read(&mut err, &mut chunk) {
                if n == 0 {
                    break;
                }
                if buf.len() < 64 * 1024 {
                    let take = n.min(64 * 1024 - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            buf
        })
    });
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(IndexError::Cancelled);
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
    };
    if cancel.load(Ordering::Acquire) {
        return Err(IndexError::Cancelled);
    }
    let count = count_handle.join().unwrap_or(0);
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(IndexError::ProbeFailed(stderr.trim().to_string()));
    }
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
    id: Option<String>,
    codec_long_name: Option<String>,
    index: Option<usize>,
    codec_type: Option<String>,
    codec_name: Option<String>,
    codec_tag_string: Option<String>,
    profile: Option<String>,
    level: Option<i32>,
    has_b_frames: Option<u32>,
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
    duration: Option<String>,
    nb_frames: Option<String>,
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
    #[serde(rename = "DURATION")]
    duration: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawSideData {
    side_data_type: Option<String>,
    rotation: Option<i32>,
    red_x: Option<String>,
    red_y: Option<String>,
    green_x: Option<String>,
    green_y: Option<String>,
    blue_x: Option<String>,
    blue_y: Option<String>,
    white_point_x: Option<String>,
    white_point_y: Option<String>,
    min_luminance: Option<String>,
    max_luminance: Option<String>,
    max_content: Option<u32>,
    max_average: Option<u32>,
}

/// `"34000/50000"` -> 0.68
fn ratio_value(s: &str) -> Option<f64> {
    match s.split_once('/') {
        Some((n, d)) => {
            let d: f64 = d.trim().parse().ok()?;
            (d != 0.0).then_some(n.trim().parse::<f64>().ok()? / d)
        }
        None => s.trim().parse().ok(),
    }
}

/// HDR10 mastering display / content light level side data in x265's syntax.
fn hdr10_from_side_data(side: &[RawSideData]) -> Option<Hdr10Metadata> {
    let mut master = None;
    let mut cll = None;
    for sd in side {
        let kind = sd.side_data_type.as_deref().unwrap_or("");
        if kind.contains("Mastering display") {
            let c = |v: &Option<String>| {
                v.as_deref()
                    .and_then(ratio_value)
                    .map(|x| (x * 50_000.0).round() as u64)
            };
            let l = |v: &Option<String>| {
                v.as_deref()
                    .and_then(ratio_value)
                    .map(|x| (x * 10_000.0).round() as u64)
            };
            if let (
                Some(gx),
                Some(gy),
                Some(bx),
                Some(by),
                Some(rx),
                Some(ry),
                Some(wx),
                Some(wy),
                Some(lmax),
                Some(lmin),
            ) = (
                c(&sd.green_x),
                c(&sd.green_y),
                c(&sd.blue_x),
                c(&sd.blue_y),
                c(&sd.red_x),
                c(&sd.red_y),
                c(&sd.white_point_x),
                c(&sd.white_point_y),
                l(&sd.max_luminance),
                l(&sd.min_luminance),
            ) {
                master = Some(format!(
                    "G({gx},{gy})B({bx},{by})R({rx},{ry})WP({wx},{wy})L({lmax},{lmin})"
                ));
            }
        } else if kind.contains("Content light level")
            && let (Some(a), Some(b)) = (sd.max_content, sd.max_average)
        {
            cll = Some(format!("{a},{b}"));
        }
    }
    (master.is_some() || cll.is_some()).then_some(Hdr10Metadata {
        master_display: master,
        max_cll: cll,
    })
}

#[derive(Deserialize)]
struct RawFrames {
    frames: Option<Vec<RawFrame>>,
}

#[derive(Deserialize)]
struct RawFrame {
    side_data_list: Option<Vec<RawSideData>>,
}

fn probe_first_frame_hdr10(
    ffprobe_path: &Path,
    input: &Path,
    cancel: &AtomicBool,
) -> Result<Option<Hdr10Metadata>, IndexError> {
    let mut cmd = Command::new(ffprobe_path);
    configure_cmd(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-read_intervals",
        "%+#1",
        "-show_frames",
        "-show_entries",
        "frame=side_data_list",
        "-of",
        "json",
        "-i",
    ])
    .arg(safe_input_arg(input))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let out = match run_cmd_cancellable(&mut cmd, cancel) {
        Ok(out) => out,
        Err(IndexError::Cancelled) => return Err(IndexError::Cancelled),
        Err(_) => return Ok(None),
    };
    let Ok(raw) = serde_json::from_slice::<RawFrames>(&out.stdout) else {
        return Ok(None);
    };
    let Some(frame) = raw.frames.and_then(|f| f.into_iter().next()) else {
        return Ok(None);
    };
    Ok(hdr10_from_side_data(
        frame.side_data_list.as_deref().unwrap_or(&[]),
    ))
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
        assert_eq!(delta.entry.pts, 3600);
    }

    #[test]
    fn hdr10_side_data_becomes_x265_syntax() {
        let side = vec![
            RawSideData {
                side_data_type: Some("Mastering display metadata".into()),
                red_x: Some("34000/50000".into()),
                red_y: Some("16000/50000".into()),
                green_x: Some("13250/50000".into()),
                green_y: Some("34500/50000".into()),
                blue_x: Some("7500/50000".into()),
                blue_y: Some("3000/50000".into()),
                white_point_x: Some("15635/50000".into()),
                white_point_y: Some("16450/50000".into()),
                min_luminance: Some("50/10000".into()),
                max_luminance: Some("10000000/10000".into()),
                ..Default::default()
            },
            RawSideData {
                side_data_type: Some("Content light level metadata".into()),
                max_content: Some(1000),
                max_average: Some(400),
                ..Default::default()
            },
        ];
        let hdr = hdr10_from_side_data(&side).expect("hdr10");
        assert_eq!(
            hdr.master_display.as_deref(),
            Some("G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,50)")
        );
        assert_eq!(hdr.max_cll.as_deref(), Some("1000,400"));
    }

    #[test]
    fn packet_csv_still_reads_flags_before_size() {
        let parsed = parse_packet_csv("0,0,512,K_,2048").expect("packet");
        assert!(parsed.entry.keyframe);
        assert_eq!(parsed.entry.size, 2048);
    }
}
