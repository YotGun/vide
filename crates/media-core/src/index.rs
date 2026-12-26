use crate::time::{MediaTimestamp, Rational};
use serde::{Deserialize, Serialize};

/// One video frame entry in presentation order (Design Doc Section 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameEntry {
    pub pts: i64,
    pub duration: Option<i64>,
    pub keyframe: bool,
    /// Elementary-stream packet size in bytes. `0` when the indexer did not record it.
    #[serde(default)]
    pub size: u32,
}

/// Version of the frame indexes built now; cached indexes of older versions are rebuilt.
pub const FRAME_INDEX_VERSION: u32 = 4;

/// Complete frame timestamp index for the primary video stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameIndex {
    pub time_base: Rational,
    pub start_time: Option<i64>,
    /// Sorted by `pts` (presentation order).
    pub entries: Vec<FrameEntry>,
    /// False when frames are decoded in the order they are shown (no B-frames).
    pub has_reordering: bool,
    /// False when timestamps are missing or packet/frame mapping is doubtful.
    pub reliable: bool,
    /// `3` stores keyframe flags and packet sizes in ffprobe's real column order.
    /// Version 2 swapped those two columns, so every frame looked like a non-keyframe.
    #[serde(default)]
    pub version: u32,
}

impl FrameIndex {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, idx: usize) -> Option<&FrameEntry> {
        self.entries.get(idx)
    }

    pub fn timestamp(&self, idx: usize) -> Option<MediaTimestamp> {
        let e = self.entries.get(idx)?;
        Some(MediaTimestamp::new(e.pts, self.time_base))
    }

    pub fn first_pts_us(&self) -> i64 {
        self.timestamp(0).map(|t| t.to_micros()).unwrap_or(0)
    }

    /// Exclusive end timestamp for an inclusive out-frame `j` (Section 5.4):
    /// `pts_(j+1)`, or `pts_j + duration_j` for the last frame.
    pub fn exclusive_end(&self, out_idx: usize) -> Option<MediaTimestamp> {
        let entry = self.entries.get(out_idx)?;
        if let Some(next) = self.entries.get(out_idx + 1) {
            return Some(MediaTimestamp::new(next.pts, self.time_base));
        }
        let dur = entry.duration.or_else(|| {
            if out_idx > 0 {
                let prev = self.entries[out_idx - 1].pts;
                let diff = entry.pts.saturating_sub(prev);
                if diff > 0 { Some(diff) } else { None }
            } else {
                None
            }
        });
        let end_pts = match dur {
            Some(d) if d > 0 => entry.pts.saturating_add(d),
            _ => {
                // Fallback ~1/30s in stream timebase
                let fallback = if self.time_base.num > 0 {
                    (self.time_base.den / (30 * self.time_base.num)).max(1)
                } else {
                    1
                };
                entry.pts.saturating_add(fallback)
            }
        };
        Some(MediaTimestamp::new(end_pts, self.time_base))
    }

    /// Shorter neighbouring frame interval around frame `idx` in microseconds (used for `eps` in Section 6.6).
    pub fn shorter_neighbor_interval_us(&self, idx: usize) -> i64 {
        let mut best: Option<i64> = None;
        if let Some(cur) = self.timestamp(idx) {
            let cur_us = cur.to_micros();
            if idx > 0
                && let Some(prev) = self.timestamp(idx - 1)
            {
                let d = (cur_us - prev.to_micros()).abs();
                if d > 0 {
                    best = Some(best.map_or(d, |b| b.min(d)));
                }
            }
            if let Some(next) = self.timestamp(idx + 1) {
                let d = (next.to_micros() - cur_us).abs();
                if d > 0 {
                    best = Some(best.map_or(d, |b| b.min(d)));
                }
            }
            if let Some(dur) = self.entries[idx].duration {
                let d = MediaTimestamp::new(dur, self.time_base).to_micros().abs();
                if d > 0 {
                    best = Some(best.map_or(d, |b| b.min(d)));
                }
            }
        }
        best.unwrap_or(16_666)
    }

    /// Binary search for the nearest frame index to a source timestamp in microseconds.
    pub fn nearest_index_for_micros(&self, target_us: i64) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let pos = self.entries.partition_point(|e| {
            MediaTimestamp::new(e.pts, self.time_base).to_micros() < target_us
        });
        if pos == 0 {
            return Some(0);
        }
        if pos >= self.entries.len() {
            return Some(self.entries.len() - 1);
        }
        let prev_us = MediaTimestamp::new(self.entries[pos - 1].pts, self.time_base).to_micros();
        let next_us = MediaTimestamp::new(self.entries[pos].pts, self.time_base).to_micros();
        if (target_us - prev_us).abs() <= (next_us - target_us).abs() {
            Some(pos - 1)
        } else {
            Some(pos)
        }
    }

    /// Binary search for the nearest frame index to a raw PTS in the stream's time_base.
    pub fn nearest_index_for_pts(&self, pts: i64) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let pos = self.entries.partition_point(|e| e.pts < pts);
        if pos == 0 {
            return Some(0);
        }
        if pos >= self.entries.len() {
            return Some(self.entries.len() - 1);
        }
        let prev = self.entries[pos - 1].pts;
        let next = self.entries[pos].pts;
        if (pts - prev).abs() <= (next - pts).abs() {
            Some(pos - 1)
        } else {
            Some(pos)
        }
    }

    /// Design Doc Section 6.3: start is copy-eligible iff in-point is a trusted keyframe.
    pub fn is_copy_eligible_start(&self, in_idx: usize, trust_keyframe_flag: bool) -> bool {
        if !self.reliable || !trust_keyframe_flag {
            return false;
        }
        self.entries.get(in_idx).is_some_and(|e| e.keyframe)
    }

    /// Design Doc Section 6.3: end is copy-eligible iff next frame is a keyframe,
    /// range ends at the last frame, or stream has no frame reordering.
    pub fn is_copy_eligible_end(&self, out_idx: usize) -> bool {
        if !self.reliable || out_idx >= self.entries.len() {
            return false;
        }
        if out_idx + 1 >= self.entries.len() {
            return true;
        }
        if !self.has_reordering {
            return true;
        }
        self.entries[out_idx + 1].keyframe
    }

    /// First keyframe index at or after `idx` (`K1` in Section 6.4).
    pub fn first_keyframe_at_or_after(&self, idx: usize) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .skip(idx)
            .find_map(|(i, e)| e.keyframe.then_some(i))
    }

    /// Last keyframe index at or before `idx` (`K2` in Section 6.4 / Snap in 6.2).
    pub fn last_keyframe_at_or_before(&self, idx: usize) -> Option<usize> {
        let clamped = idx.min(self.entries.len().saturating_sub(1));
        (0..=clamped).rev().find(|&i| self.entries[i].keyframe)
    }

    /// Sum of video packet bytes in the half-open frame range `[start, end)`.
    /// `None` for a legacy index that has no packet sizes.
    pub fn packet_bytes(&self, start: usize, end_exclusive: usize) -> Option<u64> {
        if self.version < 2 || start >= end_exclusive || start >= self.entries.len() {
            return None;
        }
        let end = end_exclusive.min(self.entries.len());
        let mut sum = 0u64;
        let mut known = 0usize;
        for entry in &self.entries[start..end] {
            if entry.size > 0 {
                sum += u64::from(entry.size);
                known += 1;
            }
        }
        (known > 0).then_some(sum)
    }

    /// Total duration of the indexed video stream in microseconds.
    pub fn total_duration_us(&self) -> i64 {
        if self.entries.is_empty() {
            return 0;
        }
        let start = self.timestamp(0).unwrap().to_micros();
        let end = self
            .exclusive_end(self.entries.len() - 1)
            .unwrap()
            .to_micros();
        (end - start).max(0)
    }
}

/// Compact binary form of a [`FrameIndex`] for the on-disk cache (about 6–8 bytes per frame;
/// JSON took about 60). Layout, all integers LEB128 varints (signed ones zigzag-encoded):
/// magic `VFI1`, version, time base num/den, start time (flag + value), flags
/// (bit 0 reordering, bit 1 reliable), frame count, then per frame: a flags varint
/// (bit 0 keyframe, bit 1 has duration), the pts delta from the previous frame, the duration
/// (if present) and the packet size.
const CACHE_MAGIC: &[u8; 4] = b"VFI1";

fn put_uv(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn put_iv(out: &mut Vec<u8>, v: i64) {
    put_uv(out, ((v << 1) ^ (v >> 63)) as u64);
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn uv(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *self.data.get(self.pos)?;
            self.pos += 1;
            v |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }

    fn iv(&mut self) -> Option<i64> {
        let u = self.uv()?;
        Some(((u >> 1) as i64) ^ -((u & 1) as i64))
    }
}

impl FrameIndex {
    /// Encode for the cache. See [`CACHE_MAGIC`] for the layout.
    pub fn to_cache_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + self.entries.len() * 8);
        out.extend_from_slice(CACHE_MAGIC);
        put_uv(&mut out, u64::from(self.version));
        put_iv(&mut out, self.time_base.num);
        put_iv(&mut out, self.time_base.den);
        match self.start_time {
            Some(t) => {
                put_uv(&mut out, 1);
                put_iv(&mut out, t);
            }
            None => put_uv(&mut out, 0),
        }
        put_uv(
            &mut out,
            u64::from(self.has_reordering) | (u64::from(self.reliable) << 1),
        );
        put_uv(&mut out, self.entries.len() as u64);
        let mut prev = 0i64;
        for e in &self.entries {
            put_uv(
                &mut out,
                u64::from(e.keyframe) | (u64::from(e.duration.is_some()) << 1),
            );
            put_iv(&mut out, e.pts.wrapping_sub(prev));
            prev = e.pts;
            if let Some(d) = e.duration {
                put_iv(&mut out, d);
            }
            put_uv(&mut out, u64::from(e.size));
        }
        out
    }

    /// Decode [`FrameIndex::to_cache_bytes`]. `None` for anything malformed or truncated.
    pub fn from_cache_bytes(data: &[u8]) -> Option<Self> {
        let rest = data.strip_prefix(CACHE_MAGIC.as_slice())?;
        let mut r = Reader { data: rest, pos: 0 };
        let version = u32::try_from(r.uv()?).ok()?;
        let time_base = Rational {
            num: r.iv()?,
            den: r.iv()?,
        };
        let start_time = match r.uv()? {
            0 => None,
            1 => Some(r.iv()?),
            _ => return None,
        };
        let flags = r.uv()?;
        let count = usize::try_from(r.uv()?).ok()?;
        // Every frame takes at least three bytes; reject counts the data can't hold.
        if count > rest.len() / 3 + 1 {
            return None;
        }
        let mut entries = Vec::with_capacity(count);
        let mut prev = 0i64;
        for _ in 0..count {
            let f = r.uv()?;
            let pts = prev.wrapping_add(r.iv()?);
            prev = pts;
            let duration = if f & 2 != 0 { Some(r.iv()?) } else { None };
            let size = u32::try_from(r.uv()?).ok()?;
            entries.push(FrameEntry {
                pts,
                duration,
                keyframe: f & 1 != 0,
                size,
            });
        }
        if r.pos != rest.len() {
            return None;
        }
        Some(Self {
            time_base,
            start_time,
            entries,
            has_reordering: flags & 1 != 0,
            reliable: flags & 2 != 0,
            version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index() -> FrameIndex {
        // 30fps, keyframe every 10 frames, B-frames present
        let tb = Rational::new(1, 30).unwrap();
        let entries = (0..30)
            .map(|i| FrameEntry {
                pts: i,
                duration: Some(1),
                keyframe: i % 10 == 0,
                size: 1000 + (i as u32 % 10) * 100,
            })
            .collect();
        FrameIndex {
            time_base: tb,
            start_time: Some(0),
            entries,
            has_reordering: true,
            reliable: true,
            version: 2,
        }
    }

    #[test]
    fn packet_bytes_sum_the_selected_range() {
        let idx = sample_index();
        assert_eq!(idx.packet_bytes(0, 2), Some(1000 + 1100));
        assert_eq!(idx.packet_bytes(0, 0), None);
        let mut legacy = idx.clone();
        legacy.version = 0;
        assert_eq!(legacy.packet_bytes(0, 10), None);
    }

    #[test]
    fn copy_eligibility_checks_both_ends() {
        let idx = sample_index();
        assert!(idx.is_copy_eligible_start(0, true));
        assert!(idx.is_copy_eligible_start(10, true));
        assert!(!idx.is_copy_eligible_start(5, true));
        // Frame 9's exclusive end is frame 10 (keyframe) -> copy-eligible end!
        assert!(idx.is_copy_eligible_end(9));
        // Frame 29 is last frame -> copy-eligible end!
        assert!(idx.is_copy_eligible_end(29));
        // Frame 15 has B-frames and next frame 16 is not keyframe -> NOT copy-eligible end
        assert!(!idx.is_copy_eligible_end(15));
    }

    #[test]
    fn nearest_index_search_works() {
        let idx = sample_index();
        assert_eq!(idx.nearest_index_for_micros(0), Some(0));
        assert_eq!(idx.nearest_index_for_micros(333_333), Some(10));
        assert_eq!(idx.nearest_index_for_pts(15), Some(15));
    }

    #[test]
    fn cache_bytes_round_trip() {
        let mut idx = sample_index();
        idx.start_time = Some(-1234);
        idx.entries[1].duration = None;
        idx.entries[2].pts = i64::MAX - 5;
        let bytes = idx.to_cache_bytes();
        let back = FrameIndex::from_cache_bytes(&bytes).unwrap();
        assert_eq!(back.entries, idx.entries);
        assert_eq!(back.time_base, idx.time_base);
        assert_eq!(back.start_time, idx.start_time);
        assert_eq!(
            (back.has_reordering, back.reliable, back.version),
            (idx.has_reordering, idx.reliable, idx.version)
        );
        for cut in 0..bytes.len() {
            assert!(FrameIndex::from_cache_bytes(&bytes[..cut]).is_none());
        }
        assert!(FrameIndex::from_cache_bytes(b"{\"json\":1}").is_none());
    }
}
