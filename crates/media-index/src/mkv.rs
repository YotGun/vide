//! Frame index of a Matroska/WebM file from its block headers, skipping the media data.
//!
//! Matroska has no sample table, but every frame starts with a header of a few bytes that
//! holds its time, size and keyframe flag. Walking from header to header reads a small
//! fraction of the file, where ffprobe reads all of it: minutes for a long recording on a
//! slow disk. The result must equal what `ffprobe -show_packets` reports, because exports
//! seek with these timestamps. libavformat's rules, checked against ffprobe in the tests:
//! - pts = cluster time + block time, in units of `TimestampScale`.
//! - A packet lasts its `BlockDuration`, else the track's `DefaultDuration`, rounded.
//! - A `SimpleBlock` has a keyframe flag. A `BlockGroup` is one without a `ReferenceBlock`.
//!
//! Anything outside what has been verified returns `None` and the caller falls back to
//! ffprobe: laced, compressed or encrypted video, other codecs, several video tracks, a
//! missing frame duration, or a file that ends early.

use media_core::{FrameEntry, FrameIndex, Rational};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TRACKS: u32 = 0x1654_AE6B;
const CLUSTER: u32 = 0x1F43_B675;
const CLUSTER_TIME: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BLOCK_DURATION: u32 = 0x9B;
const REFERENCE_BLOCK: u32 = 0xFB;
const ENCRYPTED_BLOCK: u32 = 0xAF;

/// Track and info headers larger than this aren't trusted.
const MAX_HEADER: u64 = 16 * 1024 * 1024;
const MAX_FRAMES: usize = 50_000_000;

/// Reads small pieces at increasing positions. Between large frames it reads one page at a
/// time, and further ahead where the pieces are close together.
struct Window {
    file: File,
    len: u64,
    start: u64,
    data: Vec<u8>,
}

impl Window {
    fn at(&mut self, pos: u64, want: usize) -> Option<&[u8]> {
        let end = self.start + self.data.len() as u64;
        if pos < self.start || pos + want as u64 > end {
            if pos + want as u64 > self.len {
                return None;
            }
            let near = pos >= self.start && pos < end + 16 * 1024;
            let size = if near { 128 * 1024 } else { 4096 };
            let size = (size.max(want) as u64).min(self.len - pos) as usize;
            self.data.resize(size, 0);
            self.start = pos;
            self.file.seek(SeekFrom::Start(pos)).ok()?;
            self.file.read_exact(&mut self.data).ok()?;
        }
        let from = (pos - self.start) as usize;
        self.data.get(from..from + want)
    }

    /// Element id, payload position and payload size (`None` when unknown).
    fn element(&mut self, pos: u64) -> Option<(u32, u64, Option<u64>)> {
        // An id takes up to 4 bytes and a size up to 8.
        let want = (self.len.checked_sub(pos)?).min(12) as usize;
        let (id, size, header) = element(self.at(pos, want)?)?;
        Some((id, pos + header as u64, size))
    }
}

/// Element id, payload size (`None` when unknown) and header length.
fn element(d: &[u8]) -> Option<(u32, Option<u64>, usize)> {
    let id_len = d.first()?.leading_zeros() as usize + 1;
    if id_len > 4 {
        return None;
    }
    let id = d
        .get(..id_len)?
        .iter()
        .fold(0, |v, &b| v << 8 | u32::from(b));
    let (size, size_len) = number(&d[id_len..])?;
    let unknown = size == (1 << (7 * size_len)) - 1;
    Some((id, (!unknown).then_some(size), id_len + size_len))
}

/// A variable-length number and its length in bytes.
fn number(d: &[u8]) -> Option<(u64, usize)> {
    let first = *d.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let start = u64::from(first) & ((1 << (8 - len)) - 1);
    let value = d.get(1..len)?;
    Some((value.iter().fold(start, |v, &b| v << 8 | u64::from(b)), len))
}

fn uint(d: &[u8]) -> Option<u64> {
    (d.len() <= 8).then(|| d.iter().fold(0, |v, &b| v << 8 | u64::from(b)))
}

fn children(mut d: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut out = Vec::new();
    while !d.is_empty() {
        let (id, size, header) = element(d)?;
        let end = header.checked_add(usize::try_from(size?).ok()?)?;
        out.push((id, d.get(header..end)?));
        d = &d[end..];
    }
    Some(out)
}

struct Track {
    number: u64,
    /// Nanoseconds.
    duration: Option<u64>,
}

/// The only video track, if its packets are plain frames.
fn video_track(tracks: &[u8]) -> Option<Track> {
    let mut found = None;
    for (id, entry) in children(tracks)? {
        if id != 0xAE {
            continue;
        }
        let fields = children(entry)?;
        let field = |id: u32| fields.iter().find(|(i, _)| *i == id).map(|(_, d)| *d);
        if uint(field(0x83)?)? != 1 {
            continue;
        }
        let codec = field(0x86)?;
        let codec = codec.split(|&b| b == 0).next()?;
        let plain = [
            &b"V_MPEG4/ISO/AVC"[..],
            b"V_MPEGH/ISO/HEVC",
            b"V_AV1",
            b"V_VP9",
            b"V_VP8",
        ]
        .contains(&codec);
        // ContentEncodings, CodecDelay, TrackTimestampScale.
        let changed = [0x6D80, 0x56AA, 0x23_314F]
            .iter()
            .any(|&id| field(id).is_some());
        if found.is_some() || !plain || changed {
            return None;
        }
        found = Some(Track {
            number: uint(field(0xD7)?)?,
            duration: field(0x23_E383).and_then(uint).filter(|&d| d > 0),
        });
    }
    found
}

struct Block {
    time: i64,
    keyframe: bool,
    size: u32,
}

/// `None` when the block can't be used, `Some(None)` when it belongs to another track.
fn block(file: &mut Window, pos: u64, size: u64, track: u64) -> Option<Option<Block>> {
    let d = file.at(pos, size.min(12) as usize)?;
    let (number, n) = number(d)?;
    if number != track {
        return Some(None);
    }
    let time = i64::from(i16::from_be_bytes(d.get(n..n + 2)?.try_into().ok()?));
    let flags = *d.get(n + 2)?;
    // Laced frames share a block.
    if flags & 0x06 != 0 {
        return None;
    }
    Some(Some(Block {
        time,
        keyframe: flags & 0x80 != 0,
        size: u32::try_from(size - n as u64 - 3).ok()?,
    }))
}

/// Build the frame index from block headers, or `None` to fall back to ffprobe.
pub fn index_from_blocks(input: &Path, cancel: &AtomicBool) -> Option<FrameIndex> {
    let file = File::open(input).ok()?;
    let mut file = Window {
        len: file.metadata().ok()?.len(),
        file,
        start: 0,
        data: Vec::new(),
    };
    let (id, pos, size) = file.element(0)?;
    if id != EBML {
        return None;
    }
    let (id, mut pos, size) = file.element(pos + size?)?;
    if id != SEGMENT {
        return None;
    }
    let end = match size {
        // A second segment would continue the first.
        Some(size) if pos.checked_add(size)? != file.len => return None,
        _ => file.len,
    };

    let mut scale = 1_000_000u64;
    let mut track: Option<Track> = None;
    let mut cluster_time: Option<i64> = None;
    let mut in_cluster = false;
    let mut entries: Vec<FrameEntry> = Vec::new();
    let mut has_reordering = false;
    while pos < end {
        if entries.len().is_multiple_of(256) && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (id, start, size) = file.element(pos)?;
        // Clusters are entered rather than skipped, so one of unknown size needs no
        // special care: the next cluster simply follows its last block.
        if id == CLUSTER {
            in_cluster = true;
            cluster_time = None;
            pos = start;
            continue;
        }
        let size = size?;
        pos = start.checked_add(size)?;
        if pos > end {
            return None;
        }
        match id {
            INFO | TRACKS if size > MAX_HEADER => return None,
            INFO => {
                let fields = children(file.at(start, size as usize)?)?;
                if let Some((_, d)) = fields.iter().find(|(id, _)| *id == 0x2A_D7B1) {
                    scale = uint(d).filter(|&s| s > 0)?;
                }
            }
            TRACKS if track.is_none() => {
                track = Some(video_track(file.at(start, size as usize)?)?);
            }
            CLUSTER_TIME if in_cluster => {
                cluster_time = Some(i64::try_from(uint(file.at(start, size as usize)?)?).ok()?);
            }
            ENCRYPTED_BLOCK => return None,
            SIMPLE_BLOCK | BLOCK_GROUP if in_cluster => {
                let track = track.as_ref()?;
                let mut duration = None;
                let found = if id == SIMPLE_BLOCK {
                    block(&mut file, start, size, track.number)?
                } else {
                    let mut found = None;
                    let mut reference = false;
                    let mut at = start;
                    while at < pos {
                        let (id, start, size) = file.element(at)?;
                        let size = size?;
                        at = start.checked_add(size)?;
                        if at > pos {
                            return None;
                        }
                        match id {
                            BLOCK => {
                                found = block(&mut file, start, size, track.number)?;
                                if found.is_none() {
                                    break;
                                }
                            }
                            BLOCK_DURATION => {
                                duration = Some(uint(file.at(start, size.min(9) as usize)?)?);
                            }
                            REFERENCE_BLOCK => reference = true,
                            _ => {}
                        }
                    }
                    found.map(|b| Block {
                        keyframe: !reference,
                        ..b
                    })
                };
                let Some(found) = found else {
                    continue;
                };
                let duration = duration.or(track.duration.map(|ns| (ns + scale / 2) / scale))?;
                let pts = cluster_time?.checked_add(found.time)?;
                has_reordering |= entries.last().is_some_and(|last| last.pts > pts);
                if entries.len() == MAX_FRAMES {
                    return None;
                }
                entries.push(FrameEntry {
                    pts,
                    duration: i64::try_from(duration).ok().filter(|&d| d > 0),
                    keyframe: found.keyframe,
                    size: found.size,
                });
            }
            _ => {}
        }
    }

    entries.sort_by_key(|e| e.pts);
    let start_time = entries.first()?.pts;
    let reliable = entries.windows(2).all(|w| w[0].pts != w[1].pts);
    // libavformat reduces the time base.
    let gcd = {
        let (mut a, mut b) = (scale, 1_000_000_000);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    Some(FrameIndex {
        time_base: Rational {
            num: i64::try_from(scale / gcd).ok()?,
            den: i64::try_from(1_000_000_000 / gcd).ok()?,
        },
        start_time: Some(start_time),
        entries,
        has_reordering,
        reliable,
        version: media_core::FRAME_INDEX_VERSION,
    })
}
