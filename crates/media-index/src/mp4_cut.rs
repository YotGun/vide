//! Cut an MP4/MOV by copying the wanted packets into a new file with new sample tables.
//!
//! The header says where every packet is, so nothing has to be demuxed: a clip is one read and one
//! write of its own bytes. Frames that had to be encoded again come from separate MP4 files and are
//! placed on the source's exact timestamps. Audio starts and ends to the sample, with the packets
//! its decoder needs first hidden behind the edit list.
//!
//! [`Plan::check`] reads the finished file back from its own header and compares every packet with
//! where it came from. A copy that passes decodes to exactly the source's pictures and sound.
//!
//! Only plain files are taken: one video track, audio tracks, one sample description each. Anything
//! else is [`CutError::Unsupported`], and the caller uses FFmpeg.

use crate::bitstream::{self, AvcConfig, Codec};
use crate::mp4::{
    be_i32, be_u32, be_u64, boxes, child, index_of, is_video, path, read_moov, timescale_of,
};
use media_core::{FrameEntry, FrameIndex};
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CutError {
    /// Nothing is wrong with the file, but it needs FFmpeg.
    #[error("not a plain MP4: {0}")]
    Unsupported(&'static str),
    #[error("{0}")]
    Mismatch(String),
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] io::Error),
}

type Result<T, E = CutError> = std::result::Result<T, E>;

fn need<T>(value: Option<T>, what: &'static str) -> Result<T> {
    value.ok_or(CutError::Unsupported(what))
}

/// A run of frames, numbered like the source's [`FrameIndex`].
#[derive(Debug, Clone)]
pub struct Part {
    pub frames: Range<usize>,
    /// An MP4 with exactly these frames encoded again. `None` copies them from the source.
    pub encoded: Option<PathBuf>,
}

/// Where the audio tracks come from.
#[derive(Debug, Clone, Copy)]
pub enum Audio<'a> {
    /// Cut from the source along with the video, which must not have gaps.
    Source,
    /// Finished, in an MP4 of their own.
    File(&'a Path),
    None,
}

/// What to write: the parts back to back.
pub struct Cut<'a> {
    pub source: &'a Path,
    pub index: &'a FrameIndex,
    pub parts: &'a [Part],
    /// Frames of the source to show. Others in the parts are hidden by the edit list.
    pub shown: Range<usize>,
    pub audio: Audio<'a>,
}

/// One packet of the new file: `size` bytes at `offset` of `file`.
#[derive(Debug, Clone, Copy)]
struct Piece {
    offset: u64,
    size: u32,
    file: u32,
}

/// Everything about the new file except the packets themselves.
pub struct Plan {
    files: Vec<PathBuf>,
    /// `ftyp`, `moov` and the head of `mdat`.
    header: Vec<u8>,
    /// Packets of every track in decode order.
    tracks: Vec<Vec<Piece>>,
    /// The packets again as they lie in the file: track, and a run of its packets.
    chunks: Vec<(usize, Range<usize>)>,
    codec: Codec,
    /// The frames the new file shows.
    frames: Vec<FrameEntry>,
    payload: u64,
}

/// A packet as the sample tables describe it.
#[derive(Clone, Copy)]
struct Sample {
    offset: u64,
    size: u32,
    /// Decode time and how long it lasts, in media ticks.
    time: i64,
    delta: i64,
    sync: bool,
}

/// Reads a table of (count, value) runs one value at a time.
struct Runs<'a> {
    table: &'a [u8],
    run: usize,
    left: u32,
    value: u32,
}

impl<'a> Runs<'a> {
    fn new(table: &'a [u8]) -> Self {
        Self {
            table,
            run: 0,
            left: 0,
            value: 0,
        }
    }

    fn next(&mut self) -> Option<u32> {
        while self.left == 0 {
            if self.run >= be_u32(self.table, 4)? as usize {
                return None;
            }
            self.left = be_u32(self.table, 8 + self.run * 8)?;
            self.value = be_u32(self.table, 12 + self.run * 8)?;
            self.run += 1;
        }
        self.left -= 1;
        Some(self.value)
    }
}

/// Number of packets of a track, whose sizes must all be there.
fn sample_count(stbl: &[u8]) -> Option<usize> {
    let stsz = child(stbl, b"stsz")?;
    let count = be_u32(stsz, 8)? as usize;
    let sizes = stsz[12..].len() / 4;
    (be_u32(stsz, 4)? != 0 && count <= MAX_PACKETS || count <= sizes).then_some(count)
}

/// The packets `range` (decode order) of a track.
fn samples(stbl: &[u8], range: Range<usize>) -> Option<Vec<Sample>> {
    let stsz = child(stbl, b"stsz")?;
    let fixed = be_u32(stsz, 4)?;
    if range.end > sample_count(stbl)? {
        return None;
    }
    let stsc = child(stbl, b"stsc")?;
    let runs = be_u32(stsc, 4)? as usize;
    let chunk_offset = |chunk: usize| match (child(stbl, b"stco"), child(stbl, b"co64")) {
        (Some(t), None) => be_u32(t, 8 + chunk * 4).map(u64::from),
        (None, Some(t)) => be_u64(t, 8 + chunk * 8),
        _ => None,
    };
    let stss = child(stbl, b"stss");
    let syncs = stss.map_or(Some(0), |t| be_u32(t, 4))? as usize;
    let mut deltas = Runs::new(child(stbl, b"stts")?);

    let mut out = Vec::with_capacity(range.len());
    let (mut run, mut chunk, mut per_chunk, mut left) = (0, 0, 0, 0);
    let (mut offset, mut time, mut next_sync) = (0u64, 0i64, 0);
    for i in 0..range.end {
        if left == 0 {
            // First chunk (from 1), packets per chunk, sample description.
            if run < runs && be_u32(stsc, 8 + run * 12)? as usize == chunk + 1 {
                per_chunk = be_u32(stsc, 12 + run * 12)?;
                if per_chunk == 0 || be_u32(stsc, 16 + run * 12)? != 1 {
                    return None;
                }
                run += 1;
            }
            offset = chunk_offset(chunk)?;
            chunk += 1;
            left = per_chunk;
            if left == 0 {
                return None;
            }
        }
        left -= 1;
        let size = if fixed != 0 {
            fixed
        } else {
            be_u32(stsz, 12 + i * 4)?
        };
        let delta = i64::from(deltas.next()?);
        let sync = match stss {
            None => true,
            Some(t) => {
                let mut hit = false;
                while next_sync < syncs {
                    let number = be_u32(t, 8 + next_sync * 4)? as usize;
                    if number > i + 1 {
                        break;
                    }
                    next_sync += 1;
                    hit = number == i + 1;
                }
                hit
            }
        };
        if i >= range.start {
            out.push(Sample {
                offset,
                size,
                time,
                delta,
                sync,
            });
        }
        offset = offset.checked_add(u64::from(size))?;
        time = time.checked_add(delta)?;
    }
    Some(out)
}

/// Number of the packet being decoded at `time`, which lies inside the track.
fn sample_at(stts: &[u8], time: i64) -> Option<usize> {
    let (mut start, mut number) = (0i64, 0usize);
    for run in 0..be_u32(stts, 4)? as usize {
        let count = be_u32(stts, 8 + run * 8)?;
        let delta = i64::from(be_u32(stts, 12 + run * 8)?);
        let end = delta
            .checked_mul(i64::from(count))
            .and_then(|length| start.checked_add(length))?;
        if time < end {
            return Some(number + ((time - start) / delta) as usize);
        }
        start = end;
        number += count as usize;
    }
    None
}

fn media_length(stts: &[u8]) -> Option<i64> {
    let runs = be_u32(stts, 4)? as usize;
    (0..runs).try_fold(0i64, |sum, run| {
        let count = i64::from(be_u32(stts, 8 + run * 8)?);
        sum.checked_add(count.checked_mul(i64::from(be_u32(stts, 12 + run * 8)?))?)
    })
}

/// `value` ticks of 1/`from` s in ticks of 1/`to` s, to the nearest.
fn rescale(value: i64, from: i64, to: i64) -> i64 {
    let (value, from, to) = (i128::from(value), i128::from(from), i128::from(to));
    ((value * to * 2 + from).div_euclid(from * 2)) as i64
}

/// The same, never longer.
fn rescale_down(value: i64, from: i64, to: i64) -> i64 {
    (i128::from(value) * i128::from(to)).div_euclid(i128::from(from)) as i64
}

/// The least common multiple of two clocks, if a header can hold it.
fn lcm(a: i64, b: i64) -> Option<i64> {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    (a / x).checked_mul(b).filter(|&l| u32::try_from(l).is_ok())
}

/// Where a track's media sits on the movie clock.
struct Edit {
    /// Movie ticks before anything plays.
    lead: i64,
    /// Media time played first, and how much of it, in media ticks.
    start: i64,
    length: Option<i64>,
}

fn edit_of(trak: &[u8], movie_ts: i64, media_ts: i64) -> Option<Edit> {
    let mut edit = Edit {
        lead: 0,
        start: 0,
        length: None,
    };
    let Some(elst) = path(trak, &[b"edts", b"elst"]) else {
        return Some(edit);
    };
    let count = be_u32(elst, 4)? as usize;
    let entry = |i: usize| match elst.first()? {
        0 => Some((
            i64::from(be_u32(elst, 8 + i * 12)?),
            i64::from(be_i32(elst, 12 + i * 12)?),
            be_u32(elst, 16 + i * 12)?,
        )),
        1 => Some((
            be_u64(elst, 8 + i * 20)? as i64,
            be_u64(elst, 16 + i * 20)? as i64,
            be_u32(elst, 24 + i * 20)?,
        )),
        _ => None,
    };
    let mut played = None;
    for i in 0..count {
        let (length, start, rate) = entry(i)?;
        if rate != 0x0001_0000 || length < 0 || played.is_some() {
            return None;
        }
        if start == -1 && i == 0 {
            edit.lead = length;
        } else if start >= 0 {
            played = Some((length, start));
        } else {
            return None;
        }
    }
    if let Some((length, start)) = played {
        edit.start = start;
        edit.length = (length > 0).then(|| rescale(length, movie_ts, media_ts));
    }
    (count == 0 || played.is_some()).then_some(edit)
}

/// A track that can be cut.
struct Track<'a> {
    trak: &'a [u8],
    stbl: &'a [u8],
    /// Its only sample entry: type and contents.
    entry: ([u8; 4], &'a [u8]),
    timescale: i64,
    edit: Edit,
}

impl<'a> Track<'a> {
    fn new(trak: &'a [u8], movie_ts: i64) -> Result<Self> {
        if child(trak, b"tref").is_some() {
            return Err(CutError::Unsupported("tracks that refer to each other"));
        }
        let mdhd = need(path(trak, &[b"mdia", b"mdhd"]), "no media header")?;
        let timescale = need(
            timescale_of(mdhd, 12, 20).filter(|&t| t > 0),
            "no time scale",
        )?;
        let minf = need(path(trak, &[b"mdia", b"minf"]), "no media information")?;
        let dref = need(path(minf, &[b"dinf", b"dref"]), "no data reference")?;
        let local = boxes(dref.get(8..).unwrap_or_default())
            .all(|(_, d)| d.get(3).is_some_and(|flags| flags & 1 == 1));
        if !local {
            return Err(CutError::Unsupported("media in another file"));
        }
        let stbl = need(child(minf, b"stbl"), "no sample tables")?;
        for hard in [b"stz2", b"stps", b"saiz", b"saio"] {
            if child(stbl, hard).is_some() {
                return Err(CutError::Unsupported("unusual sample tables"));
            }
        }
        let stsd = need(child(stbl, b"stsd"), "no sample description")?;
        let entries = stsd.get(8..).unwrap_or_default();
        if be_u32(stsd, 4) != Some(1) {
            return Err(CutError::Unsupported("several sample descriptions"));
        }
        Ok(Self {
            trak,
            stbl,
            entry: need(boxes(entries).next(), "no sample description")?,
            timescale: i64::from(timescale),
            edit: need(
                edit_of(trak, movie_ts, i64::from(timescale)),
                "an edit list with several cuts",
            )?,
        })
    }

    /// Boxes inside a video sample entry.
    fn video_box(&self, kind: &[u8; 4]) -> Option<&'a [u8]> {
        child(self.entry.1.get(78..)?, kind)
    }

    fn codec(&self) -> Result<Codec> {
        let nal = |config: &[u8; 4], at: usize| {
            let c = self.video_box(config)?;
            Some(usize::from(c.get(at)? & 3) + 1)
        };
        let codec = match &self.entry.0 {
            b"avc1" | b"avc3" => nal(b"avcC", 4).map(|length| Codec::H264 {
                length,
                in_band: &self.entry.0 == b"avc3",
            }),
            b"hvc1" | b"hev1" => nal(b"hvcC", 21).map(|length| Codec::Hevc {
                length,
                in_band: &self.entry.0 == b"hev1",
            }),
            b"av01" => Some(Codec::Av1),
            b"vp09" => Some(Codec::Vp9),
            _ => None,
        };
        need(codec, "a codec that is not cut here")
    }

    /// Packets an audio decoder has to see before the first one that counts.
    fn audio_preroll(&self) -> Result<usize> {
        let packets = match &self.entry.0 {
            b"mp4a" => match aac_object_type(self.entry.1) {
                Some(0x40 | 0x66..=0x68) => Some(1),
                Some(0x69 | 0x6b) => Some(2),
                _ => None,
            },
            b"ac-3" | b"ec-3" => Some(1),
            b"alac" | b"fLaC" => Some(0),
            _ => None,
        };
        need(packets, "an audio codec that is not cut here")
    }
}

/// The parameter sets of an H.264 sample entry, given with its box header.
fn avc_config(entry: &[u8]) -> Result<AvcConfig> {
    let config = entry.get(86..).and_then(|boxes| child(boxes, b"avcC"));
    need(config.and_then(AvcConfig::parse), "no parameter sets")
}

/// The same sample entry with other parameter sets.
fn with_avc_config(entry: &[u8], config: &AvcConfig) -> Option<Vec<u8>> {
    let old = child(entry.get(86..)?, b"avcC")?;
    let at = old.as_ptr() as usize - entry.as_ptr() as usize;
    if entry.get(at - 4..at) != Some(b"avcC") {
        return None;
    }
    let mut out = entry[..at - 8].to_vec();
    put(&mut out, b"avcC", |out| out.extend(config.write()));
    out.extend_from_slice(&entry[at + old.len()..]);
    let size = u32::try_from(out.len()).ok()?;
    out[..4].copy_from_slice(&size.to_be_bytes());
    Some(out)
}

/// What an encoder has to know about a source of H.264 whose copy its frames go into.
#[derive(Debug, Clone, Copy)]
pub struct EncoderHints {
    /// A number for its parameter sets. One track can only hold both if the source doesn't use it.
    pub parameter_set: u32,
    /// Whether the source names the range of its samples. FFmpeg starts filters again where
    /// pictures with a named range follow others.
    pub ranged: bool,
}

pub fn encoder_hints(source: &Path) -> Result<EncoderHints> {
    let moov = need(read_moov(&mut File::open(source)?), "no usable header")?;
    let video = boxes(&moov).find(|(t, trak)| t == b"trak" && is_video(trak));
    let stsd = video.and_then(|(_, t)| path(t, &[b"mdia", b"minf", b"stbl", b"stsd"]));
    let config = avc_config(need(
        stsd.and_then(|s| s.get(8..)),
        "no sample description",
    )?)?;
    if config.interlaced() {
        return Err(CutError::Unsupported("interlaced H.264"));
    }
    Ok(EncoderHints {
        parameter_set: need(config.free_id(), "parameter sets with every number")?,
        ranged: config.ranged(),
    })
}

/// The last frame up to `end` before which a copy from the keyframe `from` on can stop: nothing
/// after it is decoded before it. Without reordering that is `end` itself.
pub fn clean_end(source: &Path, from: usize, end: usize) -> Result<usize> {
    let moov = need(read_moov(&mut File::open(source)?), "no usable header")?;
    let (_, numbers) = need(index_of(&moov), "video tables")?;
    let numbers = need(numbers.get(from..end), "a frame outside the source")?;
    let (mut clean, mut last) = (from, 0);
    for (i, &number) in numbers.iter().enumerate() {
        // Decoded before the keyframe that a copy would start with.
        if number < numbers[0] {
            break;
        }
        last = last.max(number);
        if last - numbers[0] == i {
            clean = from + i + 1;
        }
    }
    Ok(clean)
}

/// `objectTypeIndication` of an `mp4a` entry: what is really inside.
fn aac_object_type(entry: &[u8]) -> Option<u8> {
    // QuickTime's longer sound descriptions carry the same box further in.
    let version = u16::from_be_bytes(entry.get(8..10)?.try_into().ok()?);
    let at = match version {
        0 => 28,
        1 => 44,
        _ => return None,
    };
    let inner = entry.get(at..)?;
    let esds = child(inner, b"esds").or_else(|| path(inner, &[b"wave", b"esds"]))?;
    let mut d = esds.get(4..)?;
    // Descriptor tags with sizes of up to four bytes: ES (3), then decoder config (4).
    let open = |d: &mut &[u8], tag: u8| {
        if *d.first()? != tag {
            return None;
        }
        *d = &d[1..];
        for _ in 0..4 {
            let byte = *d.first()?;
            *d = &d[1..];
            if byte & 0x80 == 0 {
                return Some(());
            }
        }
        None
    };
    open(&mut d, 3)?;
    // Three flags say what else follows here. The other five bits are a priority.
    if *d.get(2)? & 0xe0 != 0 {
        return None;
    }
    d = &d[3..];
    open(&mut d, 4)?;
    d.first().copied()
}

/// A track of the new file, ready to be written into its header.
struct NewTrack<'a> {
    /// The track it follows in everything but time and packets.
    like: &'a [u8],
    /// Its sample entry with the box header.
    entry: Vec<u8>,
    timescale: i64,
    pieces: Vec<Piece>,
    deltas: Vec<i64>,
    shifts: Vec<i64>,
    sync: Vec<bool>,
    /// Movie ticks and media start (-1 for silence) of every edit.
    edits: Vec<(i64, i64)>,
}

impl NewTrack<'_> {
    fn length(&self) -> i64 {
        self.edits.iter().map(|e| e.0).sum()
    }
}

fn put(out: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(kind);
    body(out);
    let size = (out.len() - at) as u32;
    out[at..at + 4].copy_from_slice(&size.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// A table of values as (count, value) runs.
fn put_runs(out: &mut Vec<u8>, kind: &[u8; 4], values: &[i64]) {
    put(out, kind, |out| {
        put_u32(out, 0);
        let at = out.len();
        put_u32(out, 0);
        let mut runs = 0u32;
        for run in values.chunk_by(|a, b| a == b) {
            put_u32(out, run.len() as u32);
            put_u32(out, run[0] as u32);
            runs += 1;
        }
        out[at..at + 4].copy_from_slice(&runs.to_be_bytes());
    });
}

/// A `mvhd`, `tkhd` or `mdhd` with a new duration (at `at.0` in version 0, `at.1` in version 1).
fn with_duration(header: &[u8], at: (usize, usize), duration: i64) -> Option<Vec<u8>> {
    let mut h = header.to_vec();
    match h.first()? {
        0 => h
            .get_mut(at.0..at.0 + 4)?
            .copy_from_slice(&u32::try_from(duration).ok()?.to_be_bytes()),
        1 => h
            .get_mut(at.1..at.1 + 8)?
            .copy_from_slice(&duration.to_be_bytes()),
        _ => return None,
    }
    Some(h)
}

/// `moov` of the new file. `offsets` are the chunk positions, by track.
fn movie(
    moov: &[u8],
    tracks: &[NewTrack],
    chunks: &[(usize, Range<usize>)],
    offsets: &[u64],
    wide: bool,
    movie_ts: i64,
) -> Option<Vec<u8>> {
    let mut ok = Some(());
    let mut out = Vec::new();
    put(&mut out, b"moov", |out| {
        ok = (|| {
            let mvhd = child(moov, b"mvhd")?;
            let length = tracks.iter().map(NewTrack::length).max()?;
            let mut h = with_duration(mvhd, (16, 24), length)?;
            let at = if h[0] == 0 { 12 } else { 20 };
            h.get_mut(at..at + 4)?
                .copy_from_slice(&u32::try_from(movie_ts).ok()?.to_be_bytes());
            let next = h.len().checked_sub(4)?;
            h[next..].copy_from_slice(&(tracks.len() as u32 + 1).to_be_bytes());
            put(out, b"mvhd", |out| out.extend(h));
            for (t, track) in tracks.iter().enumerate() {
                let mine: Vec<(Range<usize>, u64)> = chunks
                    .iter()
                    .zip(offsets)
                    .filter(|((of, _), _)| *of == t)
                    .map(|((_, run), at)| (run.clone(), *at))
                    .collect();
                put_track(out, track, t as u32 + 1, &mine, wide)?;
            }
            for (kind, data) in boxes(moov) {
                if matches!(&kind, b"udta" | b"meta") {
                    put(out, &kind, |out| out.extend_from_slice(data));
                }
            }
            Some(())
        })();
    });
    ok.map(|()| out)
}

fn put_track(
    out: &mut Vec<u8>,
    track: &NewTrack,
    id: u32,
    chunks: &[(Range<usize>, u64)],
    wide: bool,
) -> Option<()> {
    let mut ok = Some(());
    put(out, b"trak", |out| {
        ok = (|| {
            let mut h = with_duration(child(track.like, b"tkhd")?, (20, 28), track.length())?;
            let at = if h[0] == 0 { 12 } else { 20 };
            h.get_mut(at..at + 4)?.copy_from_slice(&id.to_be_bytes());
            put(out, b"tkhd", |out| out.extend(h));
            put(out, b"edts", |out| put_edits(out, &track.edits));
            for (kind, data) in boxes(track.like) {
                match &kind {
                    b"tkhd" | b"edts" => {}
                    b"mdia" => {
                        let mut inner = Some(());
                        put(out, &kind, |out| {
                            inner = put_media(out, data, track, chunks, wide);
                        });
                        inner?;
                    }
                    _ => put(out, &kind, |out| out.extend_from_slice(data)),
                }
            }
            Some(())
        })();
    });
    ok
}

fn put_edits(out: &mut Vec<u8>, edits: &[(i64, i64)]) {
    put(out, b"elst", |out| {
        let small = edits
            .iter()
            .all(|&(length, start)| u32::try_from(length).is_ok() && i32::try_from(start).is_ok());
        put_u32(out, if small { 0 } else { 0x0100_0000 });
        put_u32(out, edits.len() as u32);
        for &(length, start) in edits {
            if small {
                put_u32(out, length as u32);
                put_u32(out, start as i32 as u32);
            } else {
                out.extend_from_slice(&length.to_be_bytes());
                out.extend_from_slice(&start.to_be_bytes());
            }
            put_u32(out, 0x0001_0000);
        }
    });
}

fn put_media(
    out: &mut Vec<u8>,
    mdia: &[u8],
    track: &NewTrack,
    chunks: &[(Range<usize>, u64)],
    wide: bool,
) -> Option<()> {
    for (kind, data) in boxes(mdia) {
        match &kind {
            b"mdhd" => {
                let length = track.deltas.iter().sum();
                let h = with_duration(data, (16, 24), length)?;
                put(out, &kind, |out| out.extend(h));
            }
            b"minf" => put(out, &kind, |out| {
                for (kind, data) in boxes(data) {
                    put(out, &kind, |out| {
                        if &kind == b"stbl" {
                            put_tables(out, data, track, chunks, wide);
                        } else {
                            out.extend_from_slice(data);
                        }
                    });
                }
            }),
            _ => put(out, &kind, |out| out.extend_from_slice(data)),
        }
    }
    Some(())
}

fn put_tables(
    out: &mut Vec<u8>,
    old: &[u8],
    track: &NewTrack,
    chunks: &[(Range<usize>, u64)],
    wide: bool,
) {
    put(out, b"stsd", |out| {
        put_u32(out, 0);
        put_u32(out, 1);
        out.extend_from_slice(&track.entry);
    });
    put_runs(out, b"stts", &track.deltas);
    if track.shifts.iter().any(|&s| s != 0) {
        put_runs(out, b"ctts", &track.shifts);
    }
    if track.sync.iter().any(|&s| !s) {
        put(out, b"stss", |out| {
            let numbers: Vec<u32> = (1u32..)
                .zip(&track.sync)
                .filter_map(|(n, &sync)| sync.then_some(n))
                .collect();
            put_u32(out, 0);
            put_u32(out, numbers.len() as u32);
            numbers.into_iter().for_each(|n| put_u32(out, n));
        });
    }
    put(out, b"stsc", |out| {
        put_u32(out, 0);
        let at = out.len();
        put_u32(out, 0);
        let mut runs = 0u32;
        let mut last = 0;
        for (n, (run, _)) in (1u32..).zip(chunks) {
            if run.len() != last {
                last = run.len();
                put_u32(out, n);
                put_u32(out, last as u32);
                put_u32(out, 1);
                runs += 1;
            }
        }
        out[at..at + 4].copy_from_slice(&runs.to_be_bytes());
    });
    put(out, b"stsz", |out| {
        put_u32(out, 0);
        put_u32(out, 0);
        put_u32(out, track.pieces.len() as u32);
        track.pieces.iter().for_each(|p| put_u32(out, p.size));
    });
    put(out, if wide { b"co64" } else { b"stco" }, |out| {
        put_u32(out, 0);
        put_u32(out, chunks.len() as u32);
        for (_, at) in chunks {
            if wide {
                out.extend_from_slice(&at.to_be_bytes());
            } else {
                put_u32(out, *at as u32);
            }
        }
    });
    put_roll(out, old, track.pieces.len() as u32);
}

/// How many packets an audio decoder needs before one it can start from, when the old track said
/// the same for all of its packets.
fn put_roll(out: &mut Vec<u8>, old: &[u8], packets: u32) {
    let is_roll = |d: &[u8]| d.get(4..8) == Some(b"roll");
    let find = |kind: &[u8; 4]| {
        boxes(old)
            .find(|(t, d)| t == kind && is_roll(d))
            .map(|(_, d)| d)
    };
    let (Some(sgpd), Some(sbgp)) = (find(b"sgpd"), find(b"sbgp")) else {
        return;
    };
    // Version 0, one run.
    if sbgp.first() != Some(&0) || be_u32(sbgp, 8) != Some(1) || sbgp.len() < 20 {
        return;
    }
    put(out, b"sgpd", |out| out.extend_from_slice(sgpd));
    put(out, b"sbgp", |out| {
        out.extend_from_slice(&sbgp[..12]);
        put_u32(out, packets);
        out.extend_from_slice(&sbgp[16..20]);
    });
}

fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_exact_at(file, buf, offset);
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            match file.seek_read(&mut buf[done..], offset + done as u64) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// The packets of `pieces` one after the other.
fn read_pieces(files: &[File], pieces: &[Piece]) -> io::Result<Vec<u8>> {
    let mut buf = vec![0; pieces.iter().map(|p| p.size as usize).sum()];
    let mut at = 0;
    // Packets that also follow each other in their file are one read.
    for run in pieces.chunk_by(|a, b| a.file == b.file && a.offset + u64::from(a.size) == b.offset)
    {
        let len: usize = run.iter().map(|p| p.size as usize).sum();
        read_at(
            &files[run[0].file as usize],
            &mut buf[at..at + len],
            run[0].offset,
        )?;
        at += len;
    }
    Ok(buf)
}

/// First box of the file, when it is the file type.
fn file_type(file: &mut File) -> io::Result<Vec<u8>> {
    io::Seek::seek(file, io::SeekFrom::Start(0))?;
    let mut head = [0; 8];
    file.read_exact(&mut head)?;
    let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let mut out = Vec::new();
    if &head[4..] == b"ftyp" && (8..4096).contains(&size) {
        out.extend_from_slice(&head);
        file.take(u64::from(size) - 8).read_to_end(&mut out)?;
    }
    Ok(out)
}

/// Seconds of one track before the next one's packets follow in the file.
const INTERLEAVE: f64 = 0.5;

/// No header that asks for more packets or seconds is to be trusted.
const MAX_PACKETS: usize = 50_000_000;
const MAX_SECONDS: i64 = 1_000_000;

impl Plan {
    /// Lay the new file out. Reads headers and a few packets, writes nothing.
    pub fn new(cut: &Cut) -> Result<Self> {
        let mut source = File::open(cut.source)?;
        let ftyp = file_type(&mut source)?;
        let moov = need(read_moov(&mut source), "no usable header")?;
        let udta = child(&moov, b"udta");
        if udta.is_some_and(|u| child(u, b"chpl").is_some()) {
            return Err(CutError::Unsupported("chapters"));
        }
        let old_ts = child(&moov, b"mvhd").and_then(|m| timescale_of(m, 12, 20));
        let old_ts = need(old_ts.filter(|&t| t > 0), "no movie time scale")?.into();

        // Other files are read before anything borrows from them.
        let mut files = vec![cut.source.to_path_buf()];
        let mut handles = vec![source];
        let mut moovs = vec![Vec::new()];
        let others = cut.parts.iter().filter_map(|p| p.encoded.as_deref());
        let audio_file = match cut.audio {
            Audio::File(file) => Some(file),
            Audio::Source | Audio::None => None,
        };
        for path in others.chain(audio_file) {
            let mut file = File::open(path)?;
            let moov = read_moov(&mut file);
            moovs.push(moov.ok_or_else(|| CutError::Mismatch("unreadable encoded part".into()))?);
            handles.push(file);
            files.push(path.to_path_buf());
        }

        let traks = || {
            boxes(&moov)
                .filter(|(t, _)| t == b"trak")
                .map(|(_, trak)| trak)
        };
        let handler = |trak| path(trak, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12));
        if !traks().all(|t| matches!(handler(t), Some(b"vide" | b"soun"))) {
            return Err(CutError::Unsupported("tracks other than video and audio"));
        }
        let video = Track::new(
            need(traks().find(|t| is_video(t)), "no video track")?,
            old_ts,
        )?;
        let timescale = video.timescale;
        let (tracks, codec, frames) = new_video(cut, &moov, &moovs, &handles, &video)?;
        let mut tracks = vec![tracks];
        let gapless = cut
            .parts
            .windows(2)
            .all(|w| w[0].frames.end == w[1].frames.start);

        // A file with finished audio is the last one.
        let mut audio = Vec::new();
        match (cut.audio, moovs.last()) {
            (Audio::File(_), Some(moov)) => {
                let ts = child(moov, b"mvhd").and_then(|m| timescale_of(m, 12, 20));
                let ts = i64::from(need(ts, "no movie time scale")?);
                for (_, trak) in boxes(moov).filter(|(t, _)| t == b"trak") {
                    audio.push(Track::new(trak, ts)?);
                }
            }
            (Audio::Source, _) => {
                for trak in traks().filter(|t| !is_video(t)) {
                    audio.push(Track::new(trak, old_ts)?);
                }
                if !gapless && !audio.is_empty() {
                    return Err(CutError::Unsupported("audio across a gap"));
                }
            }
            _ => {}
        }

        // A clock for the movie that divides into the ticks of every track, so that all lengths
        // are exact. Its 32 bits are enough for three hours of the usual rates.
        let total: i64 = tracks[0].deltas.iter().sum();
        let common = audio
            .iter()
            .try_fold(timescale, |clock, t| lcm(clock, t.timescale));
        let movie_ts = [common, Some(timescale)]
            .into_iter()
            .flatten()
            .find(|&clock| u32::try_from(rescale(total, timescale, clock)).is_ok())
            .unwrap_or(old_ts);
        let length = tracks[0].edits[0].0;
        tracks[0].edits[0].0 = rescale_down(length, timescale, movie_ts);

        let first = video_time(cut, cut.shown.start)?;
        let last = video_time(cut, cut.shown.end)?;
        for track in &audio {
            tracks.extend(match audio_file {
                Some(_) => {
                    let length = rescale(length, timescale, track.timescale);
                    Some(whole_audio(
                        track,
                        moovs.len() as u32 - 1,
                        length,
                        movie_ts,
                    )?)
                }
                None => cut_audio(track, first..last, timescale, old_ts, movie_ts)?,
            });
        }

        let too_long =
            |t: &NewTrack| t.deltas.iter().sum::<i64>().abs() / t.timescale > MAX_SECONDS;
        if tracks.iter().any(too_long) {
            return Err(CutError::Unsupported("impossible times"));
        }
        let chunks = interleave(&tracks);
        let sizes: Vec<u64> = chunks
            .iter()
            .map(|(t, run)| {
                tracks[*t].pieces[run.clone()]
                    .iter()
                    .map(|p| u64::from(p.size))
                    .sum()
            })
            .collect();
        let payload: u64 = sizes.iter().sum();
        // Where the chunks end up depends on the size of the header, and that on nothing but
        // how wide the positions are.
        let layout = |base: u64, wide: bool| {
            let mut at = base;
            let offsets: Vec<u64> = sizes
                .iter()
                .map(|size| {
                    let here = at;
                    at += size;
                    here
                })
                .collect();
            need(
                movie(&moov, &tracks, &chunks, &offsets, wide, movie_ts),
                "a header that can't be rebuilt",
            )
        };
        let mut wide = false;
        let mut head = layout(0, wide)?.len() as u64 + ftyp.len() as u64 + 16;
        if head + payload > u64::from(u32::MAX) {
            wide = true;
            head = layout(0, wide)?.len() as u64 + ftyp.len() as u64 + 16;
        }
        let mut header = ftyp;
        header.extend(layout(head, wide)?);
        // Always the long form, so that nothing above depends on the size of the media.
        put_u32(&mut header, 1);
        header.extend_from_slice(b"mdat");
        header.extend_from_slice(&(payload + 16).to_be_bytes());
        if header.len() as u64 != head {
            return Err(CutError::Mismatch("header size changed".into()));
        }
        Ok(Self {
            files,
            header,
            tracks: tracks.into_iter().map(|t| t.pieces).collect(),
            chunks,
            codec,
            frames,
            payload,
        })
    }

    /// Size of the finished file.
    pub fn size(&self) -> u64 {
        self.header.len() as u64 + self.payload
    }

    fn open(&self) -> io::Result<Vec<File>> {
        self.files.iter().map(File::open).collect()
    }

    /// Write the file. `progress` gets the finished fraction.
    pub fn write(&self, out: &Path, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<()> {
        const BATCH: usize = 4 << 20;
        let files = self.open()?;
        let pieces: Vec<Piece> = self
            .chunks
            .iter()
            .flat_map(|(t, run)| &self.tracks[*t][run.clone()])
            .copied()
            .collect();
        let mut target = File::create_new(out)?;
        target.write_all(&self.header)?;
        std::thread::scope(|scope| {
            // One thread reads ahead while this one writes.
            let (send, batches) = std::sync::mpsc::sync_channel(2);
            scope.spawn(move || {
                let mut rest = &pieces[..];
                while !rest.is_empty() && !cancel.load(Ordering::Acquire) {
                    let mut size = 0;
                    let n = rest
                        .iter()
                        .take_while(|p| {
                            let more = size < BATCH;
                            size += p.size as usize;
                            more
                        })
                        .count();
                    let (batch, after) = rest.split_at(n);
                    rest = after;
                    if send.send(read_pieces(&files, batch)).is_err() {
                        break;
                    }
                }
            });
            let mut done = 0;
            for batch in batches {
                let batch = batch?;
                target.write_all(&batch)?;
                done += batch.len() as u64;
                progress(done as f32 / self.payload.max(1) as f32);
            }
            if cancel.load(Ordering::Acquire) {
                return Err(CutError::Cancelled);
            }
            if done != self.payload {
                return Err(CutError::Mismatch("the file came out short".into()));
            }
            Ok(())
        })
    }

    /// Read the finished file through its own header and compare it with what it was made from:
    /// the time, size and keyframe flag of every frame, and every byte of every packet. Returns
    /// the number of frames it shows.
    pub fn check(&self, out: &Path, cancel: &AtomicBool) -> Result<usize> {
        let bad = |what: &str| CutError::Mismatch(format!("the written file is wrong: {what}"));
        let mut file = File::open(out)?;
        let mut header = vec![0; self.header.len()];
        read_at(&file, &mut header, 0)?;
        if header != self.header || file.metadata()?.len() != self.size() {
            return Err(bad("header"));
        }
        let moov = read_moov(&mut file).ok_or_else(|| bad("header"))?;
        let (index, _) = index_of(&moov).ok_or_else(|| bad("video tables"))?;
        let same = |a: &FrameEntry, b: &FrameEntry| {
            (a.pts, a.size, a.keyframe) == (b.pts, b.size, b.keyframe)
        };
        if index.entries.len() != self.frames.len() {
            return Err(bad(&format!(
                "it shows {} frames instead of {}",
                index.entries.len(),
                self.frames.len()
            )));
        }
        if let Some(i) = (0..self.frames.len()).find(|&i| !same(&index.entries[i], &self.frames[i]))
        {
            return Err(bad(&format!("frame {i}")));
        }

        // (packets, where they are in the new file, whether they are video)
        let mut jobs: Vec<(&[Piece], u64, bool)> = Vec::new();
        let traks: Vec<&[u8]> = boxes(&moov)
            .filter(|(t, _)| t == b"trak")
            .map(|(_, trak)| trak)
            .collect();
        if traks.len() != self.tracks.len() {
            return Err(bad("number of tracks"));
        }
        for (trak, pieces) in traks.iter().zip(&self.tracks) {
            let found = path(trak, &[b"mdia", b"minf", b"stbl"])
                .filter(|stbl| sample_count(stbl) == Some(pieces.len()))
                .and_then(|stbl| samples(stbl, 0..pieces.len()))
                .ok_or_else(|| bad("sample tables"))?;
            let mut from = 0;
            for i in 0..pieces.len() {
                if found[i].size != pieces[i].size {
                    return Err(bad("packet sizes"));
                }
                let adjacent = found
                    .get(i + 1)
                    .is_some_and(|n| n.offset == found[i].offset + u64::from(found[i].size));
                if !adjacent || i + 1 - from >= 256 {
                    jobs.push((&pieces[from..=i], found[from].offset, is_video(trak)));
                    from = i + 1;
                }
            }
        }
        let files = self.open()?;
        let next = AtomicUsize::new(0);
        let compare = || -> Result<()> {
            while let Some(&(pieces, offset, video)) =
                jobs.get(next.fetch_add(1, Ordering::Relaxed))
            {
                if cancel.load(Ordering::Acquire) {
                    return Err(CutError::Cancelled);
                }
                let expected = read_pieces(&files, pieces)?;
                let mut written = vec![0; expected.len()];
                read_at(&file, &mut written, offset)?;
                if written != expected {
                    return Err(bad("packet data"));
                }
                let mut at = 0;
                for p in pieces.iter().filter(|_| video) {
                    let packet = &written[at..at + p.size as usize];
                    if !bitstream::well_formed(self.codec, packet) {
                        return Err(bad("a packet that is no picture"));
                    }
                    at += p.size as usize;
                }
            }
            Ok(())
        };
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
        std::thread::scope(|scope| {
            let others: Vec<_> = (1..workers).map(|_| scope.spawn(compare)).collect();
            let mut result = compare();
            for worker in others {
                let theirs = worker.join().unwrap_or_else(|_| Err(bad("check failed")));
                result = result.and(theirs);
            }
            result
        })?;
        Ok(self.frames.len())
    }
}

/// Presentation time of a frame of the source, or the end of the frame before it.
fn video_time(cut: &Cut, frame: usize) -> Result<i64> {
    let time = match cut.index.get(frame) {
        Some(e) => Some(e.pts),
        None => frame
            .checked_sub(1)
            .and_then(|i| cut.index.exclusive_end(i))
            .map(|t| t.pts),
    };
    need(time, "a frame outside the source")
}

/// The video track: packets of all parts, in order, at the source's times.
fn new_video<'a>(
    cut: &Cut,
    moov: &[u8],
    moovs: &[Vec<u8>],
    handles: &[File],
    source: &Track<'a>,
) -> Result<(NewTrack<'a>, Codec, Vec<FrameEntry>)> {
    let codec = source.codec()?;
    let (index, numbers) = need(index_of(moov), "video tables")?;
    if source.timescale != cut.index.time_base.den || cut.index.time_base.num != 1 {
        return Err(CutError::Unsupported("another time base"));
    }

    // Every packet in decode order, with its place in presentation order.
    let mut pieces = Vec::new();
    let mut shown_at = Vec::new();
    let mut sync = Vec::new();
    let mut entry = None;
    let mut sequence: Option<bitstream::Av1Sequence> = None;
    // Of H.264: the file of every part, its parameter sets and its first packet.
    let mut sets: Vec<(usize, AvcConfig, Vec<u8>)> = Vec::new();
    // Source frame and presentation time of every frame, counted from the first, and where the
    // last one ends.
    let mut times: Vec<(usize, i64)> = Vec::new();
    let mut end = 0;
    let mut next_file = 1;
    let mut copied = false;
    for part in cut.parts {
        let frames = part.frames.clone();
        let (Some(ours), Some(theirs)) = (
            index.entries.get(frames.clone()),
            cut.index.entries.get(frames.clone()),
        ) else {
            return Err(CutError::Unsupported("a frame outside the source"));
        };
        if frames.is_empty() || ours != theirs {
            return Err(CutError::Unsupported("the file is not the one indexed"));
        }
        let first = ours[0].pts;
        let base = end;
        let start = times.len();

        // The kept frames, in presentation order, and the numbers of their packets.
        let (file, stbl, kept, order): (usize, &[u8], Vec<usize>, Vec<usize>) = match &part.encoded
        {
            Some(_) => {
                let file = next_file;
                next_file += 1;
                let edge = &moovs[file];
                let (made, order) = index_of(edge)
                    .ok_or_else(|| CutError::Mismatch("unreadable encoded part".into()))?;
                let start = made.entries.first().map_or(0, |e| e.pts);
                let same = made.time_base.den == source.timescale
                    && made.entries.len() == ours.len()
                    && made
                        .entries
                        .iter()
                        .zip(ours)
                        .all(|(m, o)| m.pts - start == o.pts - first);
                if !same {
                    return Err(CutError::Mismatch(
                        "the encoder did not return the selected frames".into(),
                    ));
                }
                let trak = boxes(edge).find(|(t, trak)| t == b"trak" && is_video(trak));
                let stbl = trak.and_then(|(_, t)| path(t, &[b"mdia", b"minf", b"stbl"]));
                (
                    file,
                    need(stbl, "encoded part")?,
                    frames.clone().collect(),
                    order,
                )
            }
            None => {
                let numbers = &numbers[frames.clone()];
                // Hidden frames at the end only stay if a shown one is decoded after them.
                let shown = cut.shown.end.clamp(frames.start + 1, frames.end) - frames.start;
                let last = if shown < frames.len() {
                    numbers[..shown].iter().copied().max().unwrap_or(0)
                } else {
                    usize::MAX
                };
                let kept = frames.clone().zip(numbers).filter(|(_, n)| **n <= last);
                let (kept, order) = kept.unzip();
                (0, source.stbl, kept, order)
            }
        };
        let after = video_time(cut, kept[kept.len() - 1] + 1)?;
        end = base + after - first;
        times.extend(
            kept.iter()
                .map(|&f| (f, base + index.entries[f].pts - first)),
        );

        // Their packets have to follow each other.
        let from = order.iter().copied().min().unwrap_or(0);
        let mut place = vec![usize::MAX; order.len()];
        for (shown, &number) in order.iter().enumerate() {
            match place.get_mut(number - from) {
                Some(slot) => *slot = start + shown,
                None => return Err(CutError::Unsupported("packets out of order")),
            }
        }
        let list = need(samples(stbl, from..from + order.len()), "sample tables")?;
        let head = &list[0];
        let mut packet = vec![0; head.size as usize];
        read_at(&handles[file], &mut packet, head.offset)?;
        if !head.sync || !bitstream::starts_clean(codec, &packet) {
            return Err(CutError::Unsupported("a decoder can't start at the cut"));
        }
        let stsd = need(child(stbl, b"stsd"), "no sample description")?;
        let own_entry = need(stsd.get(8..), "no sample description")?;
        match codec {
            Codec::Av1 => {
                let this = need(bitstream::av1_sequence(&packet), "no sequence header")?;
                if sequence.as_ref().is_some_and(|s| !s.joins(&this)) {
                    return Err(CutError::Mismatch(
                        "the encoded part has another picture format".into(),
                    ));
                }
                sequence.get_or_insert(this);
            }
            Codec::H264 { .. } => sets.push((file, avc_config(own_entry)?, packet)),
            _ if file != 0 => {
                return Err(CutError::Unsupported("encoded parts of this codec"));
            }
            _ => {}
        }
        // The source describes the packets of both kinds, the encoder's file only its own.
        if !copied && (file == 0 || entry.is_none()) {
            entry = Some(own_entry.to_vec());
            copied = file == 0;
        }
        pieces.extend(list.iter().map(|s| Piece {
            offset: s.offset,
            size: s.size,
            file: file as u32,
        }));
        sync.extend(list.iter().map(|s| s.sync));
        shown_at.extend(place);
    }

    // Packets of an H.264 encoder need its parameter sets beside those of the source.
    if sets.iter().any(|(file, ..)| *file != 0) {
        let mismatch = |e: &str| CutError::Mismatch(e.into());
        let base = sets
            .iter()
            .find(|(file, ..)| *file == 0)
            .unwrap_or(&sets[0]);
        let mut all = base.1.clone();
        for (_, own, _) in sets.iter().filter(|(file, ..)| *file != 0) {
            let copies = sets.iter().filter(|(file, ..)| *file == 0);
            if copies
                .into_iter()
                .any(|(.., packet)| own.replaced_by(packet))
            {
                return Err(mismatch("parameter sets with the same number"));
            }
            all.join(own).map_err(mismatch)?;
        }
        entry = entry.and_then(|entry| with_avc_config(&entry, &all));
    }

    // Decode times are the presentation times in order, early enough for every frame.
    let ahead = |(i, &at): (usize, &usize)| times[i].1 - times[at].1;
    let delay = shown_at.iter().enumerate().map(ahead).max().unwrap_or(0);
    let shifts = shown_at.iter().enumerate();
    let shifts: Vec<i64> = shifts.map(|p| delay - ahead(p)).collect();
    let ends = times.iter().skip(1).map(|t| t.1).chain([end]);
    let deltas: Vec<i64> = ends.zip(&times).map(|(end, t)| end - t.1).collect();
    if deltas.iter().any(|&d| d <= 0) {
        return Err(CutError::Unsupported("frames with the same time"));
    }

    let visible = |t: &(usize, i64)| cut.shown.contains(&t.0);
    let first = need(times.iter().position(visible), "nothing to show")?;
    let count = times[first..].iter().take_while(|t| visible(t)).count();
    if times[first + count..].iter().any(visible) {
        return Err(CutError::Unsupported("hidden frames in the middle"));
    }
    let (origin, last) = (times[first].1, times[first + count - 1]);
    let stop = last.1 + video_time(cut, last.0 + 1)? - video_time(cut, last.0)?;

    let mut frames: Vec<FrameEntry> = times
        .iter()
        .map(|t| FrameEntry {
            pts: t.1 - origin,
            duration: None,
            keyframe: false,
            size: 0,
        })
        .collect();
    for (i, &at) in shown_at.iter().enumerate() {
        frames[at].keyframe = sync[i];
        frames[at].size = pieces[i].size;
    }
    let track = NewTrack {
        like: source.trak,
        entry: need(entry, "no sample description")?,
        timescale: source.timescale,
        pieces,
        deltas,
        shifts,
        sync,
        // In media ticks until the movie's clock is known.
        edits: vec![(stop - origin, delay + origin)],
    };
    Ok((track, codec, frames[first..first + count].to_vec()))
}

/// The packets of an audio track that sound between two presentation times of the video.
fn cut_audio<'a>(
    track: &Track<'a>,
    video: Range<i64>,
    video_ts: i64,
    old_movie_ts: i64,
    movie_ts: i64,
) -> Result<Option<NewTrack<'a>>> {
    let ts = track.timescale;
    let preroll = track.audio_preroll()?;
    // Some recorders write offsets for the sound as well, all of them 0.
    let shifted = |t: &[u8]| {
        let runs = be_u32(t, 4).unwrap_or(1) as usize;
        (0..runs).any(|run| be_u32(t, 12 + run * 8) != Some(0))
    };
    if child(track.stbl, b"ctts").is_some_and(shifted) {
        return Err(CutError::Unsupported("reordered audio"));
    }
    let stts = need(child(track.stbl, b"stts"), "no audio times")?;
    let media_end = need(media_length(stts), "bad audio times")?;
    let edit = &track.edit;
    let lead = rescale(edit.lead, old_movie_ts, ts);
    // Media time that plays at a time of the video.
    let at = |t: i64| rescale(t, video_ts, ts) - lead + edit.start;
    let last = edit
        .length
        .map_or(media_end, |l| media_end.min(edit.start + l));
    let (from, to) = (at(video.start), at(video.end).min(last));
    let start = from.max(edit.start);
    if start >= to {
        return Ok(None);
    }
    let first = need(sample_at(stts, start), "bad audio times")?;
    let stop = need(sample_at(stts, to - 1), "bad audio times")? + 1;
    let first = first.saturating_sub(preroll);
    let list = need(samples(track.stbl, first..stop), "audio tables")?;
    Ok(Some(audio_track(
        track,
        0,
        list,
        (start - from, start, to),
        movie_ts,
    )))
}

/// All of an audio track that was made for this clip, of which `length` ticks play.
fn whole_audio<'a>(
    track: &Track<'a>,
    file: u32,
    length: i64,
    movie_ts: i64,
) -> Result<NewTrack<'a>> {
    let stts = need(child(track.stbl, b"stts"), "no audio times")?;
    let start = track.edit.start;
    let end = need(media_length(stts), "bad audio times")?.min(start + length);
    let count = need(sample_count(track.stbl), "audio tables")?;
    // Rounding takes a few samples away, nothing near a tenth of a second.
    let missing = start + length - end;
    if track.edit.lead != 0 || start >= end || missing > track.timescale / 10 {
        return Err(CutError::Mismatch(
            "the sound does not fill the clip".into(),
        ));
    }
    let list = need(samples(track.stbl, 0..count), "audio tables")?;
    let times = (0, start, end);
    Ok(audio_track(track, file, list, times, movie_ts))
}

/// `silence` ticks, then the media from `start` to `end`, of which `list` holds the packets.
fn audio_track<'a>(
    track: &Track<'a>,
    file: u32,
    list: Vec<Sample>,
    (silence, start, end): (i64, i64, i64),
    movie_ts: i64,
) -> NewTrack<'a> {
    let ts = track.timescale;
    let mut edits = Vec::new();
    if silence > 0 {
        edits.push((rescale(silence, ts, movie_ts), -1));
    }
    edits.push((rescale(end - start, ts, movie_ts), start - list[0].time));
    let mut entry = Vec::new();
    put(&mut entry, &track.entry.0, |out| {
        out.extend_from_slice(track.entry.1)
    });
    NewTrack {
        like: track.trak,
        entry,
        timescale: ts,
        pieces: list
            .iter()
            .map(|s| Piece {
                offset: s.offset,
                size: s.size,
                file,
            })
            .collect(),
        deltas: list.iter().map(|s| s.delta).collect(),
        shifts: Vec::new(),
        sync: list.iter().map(|s| s.sync).collect(),
        edits,
    }
}

/// Order of the packets in the file: half a second of every track in turn.
fn interleave(tracks: &[NewTrack]) -> Vec<(usize, Range<usize>)> {
    let mut chunks = Vec::new();
    let mut next = vec![(0usize, 0i64); tracks.len()];
    let mut limit = INTERLEAVE;
    while tracks.iter().zip(&next).any(|(t, n)| n.0 < t.pieces.len()) {
        for (t, track) in tracks.iter().enumerate() {
            let (from, mut time) = next[t];
            let mut to = from;
            while to < track.pieces.len() && (time as f64) < limit * track.timescale as f64 {
                time += track.deltas[to];
                to += 1;
            }
            if to > from {
                chunks.push((t, from..to));
                next[t] = (to, time);
            }
        }
        limit += INTERLEAVE;
    }
    chunks
}
