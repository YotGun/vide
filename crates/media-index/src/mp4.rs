//! Frame index straight from an MP4/MOV header (`moov`), without reading the media data.
//!
//! Every frame's timestamp, size and keyframe flag is in the sample tables (`stts`, `ctts`,
//! `stss`, `stsz`), so a 2-hour file indexes in milliseconds instead of a full read of the file.
//! The result must equal what `ffprobe -show_packets` reports, because exports seek with these
//! timestamps. libavformat's rules, reproduced here and checked against ffprobe in the tests:
//! - pts = dts + ctts (ctts read as signed); dts accumulates the `stts` deltas from 0.
//! - With one edit at media time `M`, every timestamp is shifted by the smallest pts ≥ `M`, so
//!   the first displayed frame starts at 0 (frames before it keep negative timestamps). An empty
//!   edit before it, which holds the picture back while the sound already plays, is added.
//! - A packet's duration is the gap to the next frame in presentation order; the last frame
//!   in presentation order keeps its `stts` delta.
//!
//! Anything outside what has been verified returns `None` and the caller falls back to
//! ffprobe: fragmented files, several edits, edit rates other than 1, several video tracks,
//! compact sample sizes (`stz2`), or tables that disagree on the sample count.

use media_core::{FrameEntry, FrameIndex, Rational};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Header data larger than this isn't trusted (a 10-hour 60 fps file needs about 30 MB).
const MAX_MOOV: u64 = 256 * 1024 * 1024;
const MAX_SAMPLES: u64 = 50_000_000;

pub(crate) struct Boxes<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Iterator for Boxes<'a> {
    /// (type, payload)
    type Item = ([u8; 4], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let d = self.data;
        if self.pos + 8 > d.len() {
            return None;
        }
        let size32 = u32::from_be_bytes(d[self.pos..self.pos + 4].try_into().ok()?) as u64;
        let typ: [u8; 4] = d[self.pos + 4..self.pos + 8].try_into().ok()?;
        let (size, header) = match size32 {
            1 => {
                let big = d.get(self.pos + 8..self.pos + 16)?;
                (u64::from_be_bytes(big.try_into().ok()?), 16)
            }
            0 => ((d.len() - self.pos) as u64, 8),
            n => (n, 8),
        };
        let end = self.pos.checked_add(usize::try_from(size).ok()?)?;
        if size < header as u64 || end > d.len() {
            self.pos = d.len();
            return None;
        }
        let payload = &d[self.pos + header..end];
        self.pos = end;
        Some((typ, payload))
    }
}

pub(crate) fn boxes(data: &[u8]) -> Boxes<'_> {
    Boxes { data, pos: 0 }
}

pub(crate) fn child<'a>(data: &'a [u8], typ: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data).find(|(t, _)| t == typ).map(|(_, p)| p)
}

pub(crate) fn path<'a>(data: &'a [u8], types: &[&[u8; 4]]) -> Option<&'a [u8]> {
    types.iter().try_fold(data, |d, t| child(d, t))
}

/// Whether a `trak` is a picture track.
pub(crate) fn is_video(trak: &[u8]) -> bool {
    path(trak, &[b"mdia", b"hdlr"]).is_some_and(|h| h.get(8..12) == Some(b"vide"))
}

pub(crate) fn be_u32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn be_i32(d: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn be_u64(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

/// Read the `moov` box by walking top-level box headers (seeking over `mdat`). `None` for a
/// fragmented file (`moof`/`mvex`) or anything that isn't an ISO-BMFF / QuickTime file.
pub(crate) fn read_moov(file: &mut File) -> Option<Vec<u8>> {
    read_moov_at(file).map(|(moov, _)| moov)
}

/// `read_moov`, plus the file offset of the moov payload (for in-place patches).
fn read_moov_at(file: &mut File) -> Option<(Vec<u8>, u64)> {
    let len = file.metadata().ok()?.len();
    let mut pos = 0u64;
    let mut moov = None;
    let mut first = true;
    while pos + 8 <= len {
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut hdr = [0u8; 16];
        file.read_exact(&mut hdr[..8]).ok()?;
        let size32 = u32::from_be_bytes(hdr[..4].try_into().ok()?) as u64;
        let typ: [u8; 4] = hdr[4..8].try_into().ok()?;
        if first {
            // The first box of an MP4/MOV file is one of these; anything else isn't one.
            if !matches!(
                &typ,
                b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"pnot"
            ) {
                return None;
            }
            first = false;
        }
        let (size, header) = match size32 {
            1 => {
                file.read_exact(&mut hdr[8..16]).ok()?;
                (u64::from_be_bytes(hdr[8..16].try_into().ok()?), 16u64)
            }
            0 => (len - pos, 8),
            n => (n, 8),
        };
        if size < header || pos.checked_add(size)? > len {
            return None;
        }
        match &typ {
            b"moof" | b"mfra" => return None,
            b"moov" => {
                if moov.is_some() || size - header > MAX_MOOV {
                    return None;
                }
                let mut buf = vec![0u8; (size - header) as usize];
                file.read_exact(&mut buf).ok()?;
                moov = Some((buf, pos + header));
            }
            _ => {}
        }
        pos += size;
    }
    let moov = moov?;
    if child(&moov.0, b"mvex").is_some() {
        return None;
    }
    Some(moov)
}

/// Build the frame index from the header, or `None` to fall back to ffprobe.
pub fn index_from_header(input: &Path) -> Option<FrameIndex> {
    let mut file = File::open(input).ok()?;
    let moov = read_moov(&mut file)?;
    index_of(&moov).map(|(index, _)| index)
}

/// The size the video is meant to be shown at.
pub fn display_size(input: &Path) -> Option<(u32, u32)> {
    let moov = read_moov(&mut File::open(input).ok()?)?;
    let (_, trak) = boxes(&moov).find(|(t, trak)| t == b"trak" && is_video(trak))?;
    let tkhd = child(trak, b"tkhd")?;
    let matrix = if *tkhd.first()? == 1 { 52 } else { 40 };
    // 16.16 fixed point, after the nine numbers of the matrix.
    let size = |at| match be_u32(tkhd, matrix + at)?.saturating_add(1 << 15) >> 16 {
        0 => None,
        pixels => Some(pixels),
    };
    let (w, h) = (size(36)?, size(40)?);
    let on_its_side = be_i32(tkhd, matrix)? == 0 && be_i32(tkhd, matrix + 16)? == 0;
    Some(if on_its_side { (h, w) } else { (w, h) })
}

/// The stored bytes of the video frame at `pts` (as in [`index_from_header`]'s index).
pub fn frame_bytes(input: &Path, pts: i64) -> Option<Vec<u8>> {
    let mut file = File::open(input).ok()?;
    let moov = read_moov(&mut file)?;
    let (index, samples) = index_of(&moov)?;
    let at = index.entries.binary_search_by_key(&pts, |e| e.pts).ok()?;
    let (_, trak) = boxes(&moov).find(|(t, trak)| t == b"trak" && is_video(trak))?;
    let offset = sample_offset(path(trak, &[b"mdia", b"minf", b"stbl"])?, samples[at])?;
    let mut bytes = vec![0; index.entries[at].size as usize];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// Where sample number `sample` (decode order, from 0) starts in the file.
fn sample_offset(stbl: &[u8], sample: usize) -> Option<u64> {
    let stsc = child(stbl, b"stsc")?;
    let runs = be_u32(stsc, 4)? as usize;
    let mut first_sample = 0usize;
    let mut found = None;
    for i in 0..runs {
        let first_chunk = (be_u32(stsc, 8 + i * 12)? as usize).checked_sub(1)?;
        let per_chunk = be_u32(stsc, 12 + i * 12)? as usize;
        if per_chunk == 0 {
            return None;
        }
        let chunks = if i + 1 < runs {
            (be_u32(stsc, 20 + i * 12)? as usize)
                .checked_sub(1)?
                .checked_sub(first_chunk)?
        } else {
            usize::MAX / per_chunk
        };
        let into = sample - first_sample;
        if into / per_chunk < chunks {
            found = Some((first_chunk + into / per_chunk, sample - into % per_chunk));
            break;
        }
        first_sample += chunks * per_chunk;
    }
    let (chunk, chunk_start) = found?;
    let base = match (child(stbl, b"stco"), child(stbl, b"co64")) {
        (Some(t), None) => u64::from(be_u32(t, 8 + chunk * 4)?),
        (None, Some(t)) => be_u64(t, 8 + chunk * 8)?,
        _ => return None,
    };
    let stsz = child(stbl, b"stsz")?;
    let fixed = be_u32(stsz, 4)?;
    let before = (chunk_start..sample).try_fold(0u64, |sum, i| {
        let size = if fixed != 0 {
            fixed
        } else {
            be_u32(stsz, 12 + i * 4)?
        };
        Some(sum + u64::from(size))
    })?;
    Some(base + before)
}

/// The index, and the sample number (decode order, from 0) of each of its entries.
pub(crate) fn index_of(moov: &[u8]) -> Option<(FrameIndex, Vec<usize>)> {
    let mut video = boxes(moov).filter(|(t, trak)| t == b"trak" && is_video(trak));
    let (_, trak) = video.next()?;
    if video.next().is_some() {
        return None;
    }

    // Media time scale.
    let mdhd = path(trak, &[b"mdia", b"mdhd"])?;
    let timescale = match mdhd.first()? {
        0 => be_u32(mdhd, 12)?,
        1 => be_u32(mdhd, 20)?,
        _ => return None,
    };
    if timescale == 0 {
        return None;
    }

    let movie_ts = child(moov, b"mvhd")
        .and_then(|m| timescale_of(m, 12, 20))
        .filter(|&t| t > 0)?;

    // Edit list: none, or one plain edit: (media start, media length if bounded). Nothing may
    // play for a while before it, in media ticks.
    let mut lead = 0;
    let mut edit: Option<(i64, Option<i64>)> = None;
    if let Some(elst) = path(trak, &[b"edts", b"elst"]) {
        let count = be_u32(elst, 4)? as usize;
        for i in 0..count {
            let (length, start, rate) = match elst.first()? {
                0 => (
                    i64::from(be_u32(elst, 8 + i * 12)?),
                    i64::from(be_i32(elst, 12 + i * 12)?),
                    be_i32(elst, 16 + i * 12)?,
                ),
                1 => (
                    be_u64(elst, 8 + i * 20)? as i64,
                    be_u64(elst, 16 + i * 20)? as i64,
                    be_i32(elst, 24 + i * 20)?,
                ),
                _ => return None,
            };
            if rate != 0x0001_0000 || length < 0 || edit.is_some() {
                return None;
            }
            let ticks = i128::from(length) * i128::from(timescale);
            let movie_ts = i128::from(movie_ts);
            if start == -1 && i == 0 && count == 2 {
                lead = ((ticks * 2 + movie_ts) / (movie_ts * 2)) as i64;
            } else if start >= 0 {
                edit = Some((start, (length > 0).then_some((ticks / movie_ts) as i64)));
            } else {
                return None;
            }
        }
    }

    let stbl = path(trak, &[b"mdia", b"minf", b"stbl"])?;
    if child(stbl, b"stz2").is_some() {
        return None;
    }

    // stts: decode deltas.
    let stts = child(stbl, b"stts")?;
    let n = be_u32(stts, 4)? as usize;
    let mut deltas: Vec<i64> = Vec::new();
    for i in 0..n {
        let count = be_u32(stts, 8 + i * 8)? as u64;
        let delta = be_u32(stts, 12 + i * 8)?;
        if deltas.len() as u64 + count > MAX_SAMPLES {
            return None;
        }
        deltas.extend(std::iter::repeat_n(i64::from(delta), count as usize));
    }
    let samples = deltas.len();
    if samples == 0 {
        return None;
    }

    // stsz: sizes.
    let stsz = child(stbl, b"stsz")?;
    let fixed = be_u32(stsz, 4)?;
    if be_u32(stsz, 8)? as usize != samples {
        return None;
    }
    let size_of = |i: usize| -> Option<u32> {
        if fixed != 0 {
            Some(fixed)
        } else {
            be_u32(stsz, 12 + i * 4)
        }
    };

    // ctts: composition offsets (signed, as libavformat reads them).
    let mut offsets = vec![0i64; samples];
    if let Some(ctts) = child(stbl, b"ctts") {
        let n = be_u32(ctts, 4)? as usize;
        let mut at = 0usize;
        for i in 0..n {
            let count = be_u32(ctts, 8 + i * 8)? as usize;
            let off = i64::from(be_i32(ctts, 12 + i * 8)?);
            let end = at.checked_add(count)?;
            if end > samples {
                return None;
            }
            offsets[at..end].fill(off);
            at = end;
        }
        if at != samples {
            return None;
        }
    }

    // stss: keyframes (absent means every sample is a sync sample).
    let mut keyframe = vec![true; samples];
    if let Some(stss) = child(stbl, b"stss") {
        keyframe.fill(false);
        let n = be_u32(stss, 4)? as usize;
        for i in 0..n {
            let s = be_u32(stss, 8 + i * 4)? as usize;
            if s == 0 || s > samples {
                return None;
            }
            keyframe[s - 1] = true;
        }
    }

    let mut pts = Vec::with_capacity(samples);
    let mut dts = 0i64;
    for i in 0..samples {
        pts.push(dts.checked_add(offsets[i])?);
        dts = dts.checked_add(deltas[i])?;
    }

    let first = match edit {
        Some((m, _)) => *pts.iter().filter(|&&p| p >= m).min()?,
        None => 0,
    };
    // Samples the edit hides (before its start, or from its end on) are decoded but never
    // shown; ffprobe flags them as discarded and the index leaves them out.
    let shown = |p: i64| match edit {
        Some((m, length)) => p >= first && length.is_none_or(|l| p < m + l),
        None => true,
    };

    // Presentation-order durations.
    let mut order: Vec<usize> = (0..samples).collect();
    order.sort_by_key(|&i| pts[i]);
    let mut duration = vec![0i64; samples];
    for w in order.windows(2) {
        duration[w[0]] = pts[w[1]] - pts[w[0]];
    }
    let last = *order.last()?;
    duration[last] = deltas[last];

    let has_reordering = pts.windows(2).any(|w| w[1] < w[0]);

    let mut entries = Vec::with_capacity(samples);
    for i in 0..samples {
        if !shown(pts[i]) {
            continue;
        }
        let entry = FrameEntry {
            pts: pts[i] - first + lead,
            duration: Some(duration[i]).filter(|&d| d > 0),
            keyframe: keyframe[i],
            size: size_of(i)?,
        };
        entries.push((entry, i));
    }
    entries.sort_by_key(|(e, _)| e.pts);
    let (entries, numbers): (Vec<FrameEntry>, Vec<usize>) = entries.into_iter().unzip();
    let duplicate = entries.windows(2).any(|w| w[0].pts == w[1].pts);

    // ffprobe's stream start_time: the first displayed frame.
    if entries.is_empty() {
        return None;
    }
    let start_time = match edit {
        Some(_) => Some(lead),
        None => entries.first().map(|e| e.pts),
    };

    let index = FrameIndex {
        time_base: Rational {
            num: 1,
            den: i64::from(timescale),
        },
        start_time,
        entries,
        has_reordering,
        reliable: !duplicate,
        version: media_core::FRAME_INDEX_VERSION,
    };
    Some((index, numbers))
}

/// Offset of `inner` inside `outer` (both slices of the same buffer).
fn offset_in(outer: &[u8], inner: &[u8]) -> usize {
    inner.as_ptr() as usize - outer.as_ptr() as usize
}

/// Presentation times (dts + ctts, before any edit) of a track's samples, sorted, plus the
/// stts delta of the sample shown last.
fn track_presentation_times(trak: &[u8]) -> Option<(Vec<i64>, i64)> {
    let stbl = path(trak, &[b"mdia", b"minf", b"stbl"])?;
    let stts = child(stbl, b"stts")?;
    let mut deltas = Vec::new();
    for i in 0..be_u32(stts, 4)? as usize {
        let count = be_u32(stts, 8 + i * 8)? as usize;
        if deltas.len() + count > MAX_SAMPLES as usize {
            return None;
        }
        deltas.extend(std::iter::repeat_n(
            i64::from(be_u32(stts, 12 + i * 8)?),
            count,
        ));
    }
    let mut offsets = vec![0i64; deltas.len()];
    if let Some(ctts) = child(stbl, b"ctts") {
        let mut at = 0usize;
        for i in 0..be_u32(ctts, 4)? as usize {
            let count = be_u32(ctts, 8 + i * 8)? as usize;
            let off = i64::from(be_i32(ctts, 12 + i * 8)?);
            let end = (at + count).min(offsets.len());
            offsets[at..end].fill(off);
            at = end;
        }
    }
    let mut dts = 0i64;
    let mut times: Vec<(i64, i64)> = deltas
        .iter()
        .zip(&offsets)
        .map(|(&d, &o)| {
            let t = (dts + o, d);
            dts += d;
            t
        })
        .collect();
    times.sort_by_key(|t| t.0);
    let last_delta = times.last()?.1;
    Some((times.into_iter().map(|t| t.0).collect(), last_delta))
}

/// Single-entry edit list of a track: (offset of the entry in `moov`, version, media_time).
fn single_edit(moov: &[u8], trak: &[u8]) -> Option<(usize, u8, i64)> {
    let elst = path(trak, &[b"edts", b"elst"])?;
    if be_u32(elst, 4)? != 1 {
        return None;
    }
    let version = *elst.first()?;
    let media_time = match version {
        0 => i64::from(be_i32(elst, 12)?),
        1 => be_u64(elst, 16)? as i64,
        _ => return None,
    };
    Some((offset_in(moov, elst) + 8, version, media_time))
}

pub(crate) fn timescale_of(header: &[u8], v0_at: usize, v1_at: usize) -> Option<u32> {
    match header.first()? {
        0 => be_u32(header, v0_at),
        1 => be_u32(header, v1_at),
        _ => None,
    }
}

/// Make a stream-copied MP4/MOV start on its `skip`-th video frame (presentation order) and
/// show exactly `count` frames, by rewriting the edit lists ffmpeg wrote: the copy starts at
/// the previous keyframe and carries reference frames past the last one, and the edit list
/// hides them. Audio edits move with the video start and end at the same time. Header
/// durations are updated to match. Only fixed-size fields change, in place.
pub fn trim_with_edit_list(file_path: &Path, skip: usize, count: usize) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(file_path)
        .map_err(|e| e.to_string())?;
    let (moov, moov_at) = read_moov_at(&mut file).ok_or("not a plain MP4/MOV file")?;
    let mvhd = child(&moov, b"mvhd").ok_or("no mvhd")?;
    let movie_ts = timescale_of(mvhd, 12, 20)
        .filter(|&t| t > 0)
        .ok_or("bad mvhd")?;

    let traks: Vec<&[u8]> = boxes(&moov)
        .filter(|(t, _)| t == b"trak")
        .map(|(_, p)| p)
        .collect();
    let handler = |trak: &[u8]| {
        path(trak, &[b"mdia", b"hdlr"])
            .and_then(|h| h.get(8..12))
            .map(<[u8]>::to_vec)
    };
    let media_ts = |trak: &[u8]| {
        path(trak, &[b"mdia", b"mdhd"])
            .and_then(|m| timescale_of(m, 12, 20))
            .filter(|&t| t > 0)
    };

    let video = traks
        .iter()
        .copied()
        .find(|t| handler(t).as_deref() == Some(b"vide"))
        .ok_or("no video track")?;
    let v_ts = media_ts(video).ok_or("bad video mdhd")?;
    let (times, last_delta) = track_presentation_times(video).ok_or("bad video sample tables")?;
    let start = *times
        .get(skip)
        .ok_or("selection starts past the copied frames")?;
    let end = match times.get(skip + count) {
        Some(&t) => t,
        None if skip + count == times.len() => times[times.len() - 1] + last_delta,
        None => return Err("selection ends past the copied frames".into()),
    };
    let (v_entry, v_ver, v_old_start) =
        single_edit(&moov, video).ok_or("video track has no single edit to adjust")?;
    let movie_dur = ((end - start) as i128 * movie_ts as i128 / v_ts as i128) as i64;
    if movie_dur <= 0 {
        return Err("empty selection".into());
    }
    let shift_secs = (start - v_old_start) as f64 / v_ts as f64;

    // (absolute file offset, bytes) to write.
    let mut writes: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut edit = |entry: usize, version: u8, media_time: i64| {
        let at = moov_at + entry as u64;
        match version {
            0 => {
                writes.push((at, (movie_dur as u32).to_be_bytes().to_vec()));
                writes.push((at + 4, (media_time as i32).to_be_bytes().to_vec()));
            }
            _ => {
                writes.push((at, (movie_dur as u64).to_be_bytes().to_vec()));
                writes.push((at + 8, media_time.to_be_bytes().to_vec()));
            }
        }
    };
    edit(v_entry, v_ver, start);
    let mut patched = vec![video];
    // Audio, subtitles and data tracks start and end with the video.
    for trak in traks.iter().copied().filter(|t| !std::ptr::eq(*t, video)) {
        let (Some(a_ts), Some((entry, ver, old))) = (media_ts(trak), single_edit(&moov, trak))
        else {
            continue;
        };
        let new_start = old + (shift_secs * a_ts as f64).round() as i64;
        if new_start >= 0 {
            edit(entry, ver, new_start);
            patched.push(trak);
        }
    }
    // Track and movie durations (movie time scale) follow the edits.
    for trak in &patched {
        if let Some(tkhd) = child(trak, b"tkhd") {
            let off = moov_at + offset_in(&moov, tkhd) as u64;
            match tkhd.first() {
                Some(0) => writes.push((off + 20, (movie_dur as u32).to_be_bytes().to_vec())),
                Some(1) => writes.push((off + 28, (movie_dur as u64).to_be_bytes().to_vec())),
                _ => {}
            }
        }
    }
    let mvhd_off = moov_at + offset_in(&moov, mvhd) as u64;
    match mvhd.first() {
        Some(0) => writes.push((mvhd_off + 16, (movie_dur as u32).to_be_bytes().to_vec())),
        Some(1) => writes.push((mvhd_off + 24, (movie_dur as u64).to_be_bytes().to_vec())),
        _ => {}
    }
    if v_ver == 0 && (movie_dur > u32::MAX as i64 || start > i32::MAX as i64) {
        return Err("edit values don't fit the edit list".into());
    }
    for (at, bytes) in writes {
        file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    Ok(())
}
