//! The few facts about coded video packets that decide where a copy may start and what may be
//! joined to it. Packets are read as MP4 stores them: length-prefixed NAL units for H.264 and
//! H.265, open bitstream units for AV1.

/// How the packets of a track are written, from its sample entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// NAL unit length size in bytes, and whether parameter sets may sit in the packets.
    H264 {
        length: usize,
        in_band: bool,
    },
    Hevc {
        length: usize,
        in_band: bool,
    },
    Av1,
    Vp9,
}

/// Split a packet into NAL units. `None` unless they fill it exactly.
fn nal_units(packet: &[u8], length: usize) -> Option<Vec<&[u8]>> {
    let mut units = Vec::new();
    let mut rest = packet;
    while !rest.is_empty() {
        let (size, after) = rest.split_at_checked(length)?;
        let size = size.iter().fold(0usize, |n, &b| n << 8 | usize::from(b));
        if size == 0 {
            return None;
        }
        let (unit, after) = after.split_at_checked(size)?;
        units.push(unit);
        rest = after;
    }
    (!units.is_empty()).then_some(units)
}

/// Split an AV1 temporal unit into (type, payload). `None` unless they fill it exactly.
fn obus(packet: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut units = Vec::new();
    let mut rest = packet;
    while !rest.is_empty() {
        let head = rest[0];
        if head & 0x80 != 0 {
            return None;
        }
        rest = &rest[1..];
        if head & 4 != 0 {
            rest = rest.get(1..)?;
        }
        let size = if head & 2 != 0 {
            let mut size = 0u64;
            let mut shift = 0;
            loop {
                let (&byte, after) = rest.split_first()?;
                rest = after;
                size |= u64::from(byte & 0x7f) << shift;
                shift += 7;
                if byte & 0x80 == 0 {
                    break;
                }
                if shift > 28 {
                    return None;
                }
            }
            usize::try_from(size).ok()?
        } else {
            rest.len()
        };
        let (unit, after) = rest.split_at_checked(size)?;
        units.push((head >> 3 & 15, unit));
        rest = after;
    }
    (!units.is_empty()).then_some(units)
}

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_FRAME_HEADER: u8 = 3;
const OBU_FRAME: u8 = 6;

/// Whether the packet is put together the way its codec requires. Bytes read from a wrong place
/// practically never are.
pub fn well_formed(codec: Codec, packet: &[u8]) -> bool {
    match codec {
        Codec::H264 { length, .. } | Codec::Hevc { length, .. } => {
            nal_units(packet, length).is_some()
        }
        Codec::Av1 => obus(packet).is_some_and(|units| {
            units
                .iter()
                .any(|(t, _)| matches!(*t, OBU_FRAME | OBU_FRAME_HEADER))
        }),
        Codec::Vp9 => packet.first().is_some_and(|b| b >> 6 == 2),
    }
}

/// Whether a decoder can start at this packet and show every later one. The container's keyframe
/// flag alone does not say so: recorders also set it on H.264 I-frames in an open GOP, whose
/// neighbours still need the frames before them.
pub fn starts_clean(codec: Codec, packet: &[u8]) -> bool {
    match codec {
        Codec::H264 { length, in_band } => nal_units(packet, length).is_some_and(|units| {
            let types: Vec<u8> = units.iter().map(|u| u[0] & 31).collect();
            // Slice data partitions (2-4) and other slices (1) don't start a stream.
            types.contains(&5)
                && !types.iter().any(|t| matches!(t, 1..=4))
                && (!in_band || types.contains(&7) && types.contains(&8))
        }),
        Codec::Hevc { length, in_band } => nal_units(packet, length).is_some_and(|units| {
            let types: Vec<u8> = units.iter().map(|u| u[0] >> 1 & 63).collect();
            // 16 to 21: every kind of random access picture.
            types.iter().any(|t| matches!(t, 16..=21))
                && !types.iter().any(|t| *t < 16)
                && (!in_band || types.contains(&33) && types.contains(&34))
        }),
        Codec::Av1 => av1_sequence(packet).is_some(),
        // Frame marker 2, not a repeat of an earlier frame, frame type 0 (key). Profile 3 has one
        // more bit in between.
        Codec::Vp9 => packet.first().is_some_and(|&b| {
            let bits = if b >> 4 & 3 == 3 { b << 1 } else { b };
            b >> 6 == 2 && bits & 0x0c == 0
        }),
    }
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn get(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *self.data.get(self.at / 8)?;
            v = v << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(v)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.get(1)? == 1)
    }

    /// A number written as its length in zeros first: `ue(v)` of H.264, `uvlc` of AV1.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros == 32 {
                return Some(u32::MAX);
            }
        }
        Some(self.get(zeros)? + ((1u32 << zeros) - 1))
    }

    /// `se(v)` of H.264: 0, 1, -1, 2, -2, ...
    fn se(&mut self) -> Option<i64> {
        let n = i64::from(self.ue()?);
        Some(if n % 2 == 1 { n / 2 + 1 } else { -n / 2 })
    }
}

/// Primaries, transfer and matrix of pictures that don't say.
const NO_COLOR: (u32, u32, u32) = (2, 2, 2);

/// Whether two descriptions of the colours agree, or one of them leaves it to the container.
fn same_color(a: (u32, u32, u32, bool), b: (u32, u32, u32, bool)) -> bool {
    // No primaries and no transfer have the number 0, but some encoders write it for unknown ones.
    let known = |n: u32| if n == 0 { 2 } else { n };
    let named = |c: (u32, u32, u32, bool)| (known(c.0), known(c.1), c.2);
    let (named_a, named_b) = (named(a), named(b));
    a.3 == b.3 && (named_a == named_b || named_a == NO_COLOR || named_b == NO_COLOR)
}

/// What an AV1 sequence header says about the pictures that follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Av1Sequence {
    pub profile: u32,
    /// `seq_level_idx`: 0 is level 2.0, 8 is 4.0, 31 is unrestricted.
    pub level: u32,
    pub size: (u32, u32),
    pub bit_depth: u32,
    /// Monochrome, then the chroma subsampling in x and y.
    pub chroma: (bool, u32, u32),
    /// Primaries, transfer, matrix, and whether samples use the full range.
    pub color: (u32, u32, u32, bool),
}

impl Av1Sequence {
    /// Whether pictures of both belong in one track: everything a player sets up once. The level
    /// may differ, and so may the colours if one side leaves them to the container.
    pub fn joins(&self, other: &Self) -> bool {
        (self.profile, self.size, self.bit_depth, self.chroma)
            == (other.profile, other.size, other.bit_depth, other.chroma)
            && same_color(self.color, other.color)
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut b = Bits { data, at: 0 };
        let profile = b.get(3)?;
        b.flag()?; // still picture
        if b.flag()? {
            return None; // A header for single images only.
        }
        let mut delay_bits = None;
        if b.flag()? {
            b.get(32)?;
            b.get(32)?;
            if b.flag()? {
                b.ue()?;
            }
            if b.flag()? {
                delay_bits = Some(b.get(5)? as usize + 1);
                b.get(32)?;
                b.get(10)?;
            }
        }
        let display_delay = b.flag()?;
        let points = b.get(5)? + 1;
        let mut level = 0;
        for i in 0..points {
            b.get(12)?;
            let l = b.get(5)?;
            if i == 0 {
                level = l;
            }
            if l > 7 {
                b.flag()?;
            }
            if let Some(n) = delay_bits
                && b.flag()?
            {
                b.get(n)?;
                b.get(n)?;
                b.flag()?;
            }
            if display_delay && b.flag()? {
                b.get(4)?;
            }
        }
        let (wn, hn) = (b.get(4)? as usize + 1, b.get(4)? as usize + 1);
        let size = (b.get(wn)? + 1, b.get(hn)? + 1);
        if b.flag()? {
            b.get(7)?;
        }
        b.get(3)?; // superblock size, filter intra, intra edge filter
        b.get(4)?; // compound modes, warped motion, dual filter
        let order_hint = b.flag()?;
        if order_hint {
            b.get(2)?;
        }
        let screen_content = if b.flag()? { 2 } else { b.get(1)? };
        if screen_content > 0 && !b.flag()? {
            b.flag()?;
        }
        if order_hint {
            b.get(3)?;
        }
        b.get(3)?; // superres, CDEF, loop restoration

        let high = b.flag()?;
        let twelve = profile == 2 && high && b.flag()?;
        let bit_depth = if twelve {
            12
        } else if high {
            10
        } else {
            8
        };
        let mono = profile != 1 && b.flag()?;
        let described = if b.flag()? {
            (b.get(8)?, b.get(8)?, b.get(8)?)
        } else {
            NO_COLOR
        };
        let (full, sx, sy) = if mono {
            (b.flag()?, 1, 1)
        } else if described == (1, 13, 0) {
            (true, 0, 0)
        } else {
            let full = b.flag()?;
            let (sx, sy) = match profile {
                0 => (1, 1),
                1 => (0, 0),
                _ if twelve => {
                    let x = b.get(1)?;
                    (x, if x == 1 { b.get(1)? } else { 0 })
                }
                _ => (1, 0),
            };
            (full, sx, sy)
        };
        Some(Self {
            profile,
            level,
            size,
            bit_depth,
            chroma: (mono, sx, sy),
            color: (described.0, described.1, described.2, full),
        })
    }
}

/// The sequence header of an AV1 packet that resets the decoder: the header itself, then a key
/// frame that is shown at once. `None` for every other packet.
pub fn av1_sequence(packet: &[u8]) -> Option<Av1Sequence> {
    let mut sequence = None;
    for (kind, data) in obus(packet)? {
        match kind {
            OBU_SEQUENCE_HEADER => sequence = Some(Av1Sequence::parse(data)?),
            OBU_FRAME | OBU_FRAME_HEADER => {
                let first = *data.first()?;
                // Not a repeat of an earlier frame, frame type 0 (key), shown.
                return if first >> 4 == 0b0001 { sequence } else { None };
            }
            _ => {}
        }
    }
    None
}

/// What an H.264 sequence parameter set says about the pictures that use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H264Sequence {
    pub id: u32,
    pub profile: u8,
    /// Chroma format, whether its planes are separate, and the bits of luma and chroma above 8.
    pub format: (u32, u32, u32, u32),
    /// Size in macroblocks, and what is cropped from it on the left, right, top and bottom.
    pub size: (u32, u32, [u32; 4]),
    pub progressive: bool,
    /// Primaries, transfer, matrix, and whether samples use the full range.
    pub color: (u32, u32, u32, bool),
    /// Whether it names the range at all. Without that, the limited one is assumed.
    pub ranged: bool,
}

impl H264Sequence {
    /// Whether pictures of both belong in one track. The numbers of the sets may differ, and so
    /// may everything that only matters within one of them.
    pub fn joins(&self, other: &Self) -> bool {
        (self.format, self.size, self.progressive) == (other.format, other.size, other.progressive)
            && same_color(self.color, other.color)
    }

    fn parse(unit: &[u8]) -> Option<Self> {
        let data = unescape(unit);
        let mut b = Bits { data: &data, at: 8 };
        let profile = b.get(8)? as u8;
        b.get(16)?; // constraints, level
        let id = b.ue()?;
        let mut format = (1, 0, 0, 0);
        // The profiles that name their format.
        if matches!(
            profile,
            44 | 83 | 86 | 100 | 110 | 118 | 122 | 128 | 134 | 135 | 138 | 139 | 244
        ) {
            format.0 = b.ue()?;
            if format.0 == 3 {
                format.1 = b.get(1)?;
            }
            (format.2, format.3) = (b.ue()?, b.ue()?);
            b.flag()?; // lossless
            if b.flag()? {
                for list in 0..if format.0 == 3 { 12 } else { 8 } {
                    if b.flag()? {
                        scaling_list(&mut b, if list < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        b.ue()?; // length of frame numbers
        match b.ue()? {
            0 => {
                b.ue()?;
            }
            1 => {
                b.flag()?;
                b.se()?;
                b.se()?;
                for _ in 0..b.ue()?.min(255) {
                    b.se()?;
                }
            }
            _ => {}
        }
        b.ue()?; // reference frames
        b.flag()?;
        let (width, height) = (b.ue()?.checked_add(1)?, b.ue()?.checked_add(1)?);
        let progressive = b.flag()?;
        if !progressive {
            b.flag()?;
        }
        b.flag()?;
        let mut crop = [0; 4];
        if b.flag()? {
            for edge in &mut crop {
                *edge = b.ue()?;
            }
        }
        let mut color = (NO_COLOR.0, NO_COLOR.1, NO_COLOR.2, false);
        let mut ranged = false;
        if b.flag()? {
            // Shape of a pixel, then overscan.
            if b.flag()? && b.get(8)? == 255 {
                b.get(32)?;
            }
            if b.flag()? {
                b.flag()?;
            }
            ranged = b.flag()?;
            if ranged {
                b.get(3)?;
                color.3 = b.flag()?;
                if b.flag()? {
                    (color.0, color.1, color.2) = (b.get(8)?, b.get(8)?, b.get(8)?);
                }
            }
        }
        Some(Self {
            id,
            profile,
            format,
            size: (width, height, crop),
            progressive,
            color,
            ranged,
        })
    }
}

fn scaling_list(b: &mut Bits, size: usize) -> Option<()> {
    let (mut last, mut next) = (8, 8);
    for _ in 0..size {
        if next != 0 {
            next = (last + b.se()?).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// A NAL unit without the bytes that keep start codes out of it.
fn unescape(unit: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for &byte in unit {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// The number of a picture parameter set.
fn picture_set_id(unit: &[u8]) -> Option<u32> {
    Bits {
        data: &unescape(unit),
        at: 8,
    }
    .ue()
}

/// The contents of an `avcC` box: how H.264 packets are written and the parameter sets they use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcConfig {
    /// Version, profile, its constraints, level, and the size of the NAL unit lengths.
    head: [u8; 5],
    sequences: Vec<Vec<u8>>,
    pictures: Vec<Vec<u8>>,
    /// Chroma format and bit depths, which only the High profiles have.
    rest: Vec<u8>,
}

impl AvcConfig {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let (&head, mut data) = data.split_first_chunk::<5>()?;
        let mut sets = |mask: u8| {
            let (count, mut after) = data.split_first()?;
            let mut sets = Vec::new();
            for _ in 0..count & mask {
                let (size, rest) = after.split_first_chunk::<2>()?;
                let (set, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes(*size)))?;
                sets.push(set.to_vec());
                after = rest;
            }
            data = after;
            Some(sets)
        };
        let (sequences, pictures) = (sets(31)?, sets(255)?);
        Some(Self {
            head,
            sequences,
            pictures,
            rest: data.to_vec(),
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = self.head.to_vec();
        for (mark, sets) in [(0xe0, &self.sequences), (0, &self.pictures)] {
            out.push(mark | sets.len() as u8);
            for set in sets {
                out.extend_from_slice(&(set.len() as u16).to_be_bytes());
                out.extend_from_slice(set);
            }
        }
        out.extend_from_slice(&self.rest);
        out
    }

    /// The smallest number neither a sequence nor a picture set has.
    pub fn free_id(&self) -> Option<u32> {
        let sequences = self.sequences.iter().map(|s| H264Sequence::parse(s));
        let mut used = sequences.map(|s| Some(s?.id)).collect::<Option<Vec<_>>>()?;
        let pictures = self.pictures.iter().map(|p| picture_set_id(p));
        used.extend(pictures.collect::<Option<Vec<_>>>()?);
        (0..32).find(|id| !used.contains(id))
    }

    /// Whether any of the sequences names the range of its samples.
    pub fn ranged(&self) -> bool {
        let mut sequences = self.sequences.iter().filter_map(|s| H264Sequence::parse(s));
        sequences.any(|s| s.ranged)
    }

    /// Whether a packet brings a parameter set that would replace one of these.
    pub fn replaced_by(&self, packet: &[u8]) -> bool {
        let length = usize::from(self.head[4] & 3) + 1;
        nal_units(packet, length)
            .into_iter()
            .flatten()
            .any(|unit| match unit[0] & 31 {
                7 => self.clashes(&self.sequences, unit, |s| Some(H264Sequence::parse(s)?.id)),
                8 => self.clashes(&self.pictures, unit, picture_set_id),
                _ => false,
            })
    }

    fn clashes(&self, sets: &[Vec<u8>], new: &[u8], id: impl Fn(&[u8]) -> Option<u32>) -> bool {
        let same = |set: &&Vec<u8>| id(set) == id(new);
        sets.iter().find(same).is_some_and(|set| set != new)
    }

    /// Take in the parameter sets of another track, so that one track can hold the packets of
    /// both. Fails if a decoder would have to be set up anew between them.
    pub fn join(&mut self, other: &Self) -> Result<(), &'static str> {
        let parse = |c: &Self| -> Option<Vec<H264Sequence>> {
            c.sequences.iter().map(|s| H264Sequence::parse(s)).collect()
        };
        let (Some(ours), Some(theirs)) = (parse(self), parse(other)) else {
            return Err("unreadable parameter sets");
        };
        let fits = |a: &H264Sequence, b: &H264Sequence| a.joins(b) && b.profile <= a.profile;
        if self.head[4] & 3 != other.head[4] & 3
            || !ours.iter().all(|a| theirs.iter().all(|b| fits(a, b)))
        {
            return Err("the encoded part has another picture format");
        }
        let sequence = |s: &[u8]| Some(H264Sequence::parse(s)?.id);
        if other
            .sequences
            .iter()
            .any(|s| self.clashes(&self.sequences, s, sequence))
            || other
                .pictures
                .iter()
                .any(|p| self.clashes(&self.pictures, p, picture_set_id))
        {
            return Err("parameter sets with the same number");
        }
        let add = |sets: &mut Vec<Vec<u8>>, more: &[Vec<u8>]| {
            for set in more {
                if !sets.contains(set) {
                    sets.push(set.clone());
                }
            }
        };
        add(&mut self.sequences, &other.sequences);
        add(&mut self.pictures, &other.pictures);
        if self.sequences.len() > 31 || self.pictures.len() > 255 {
            return Err("too many parameter sets");
        }
        // Constraints that hold for both, and a level that is enough for both.
        self.head[2] &= other.head[2];
        self.head[3] = self.head[3].max(other.head[3]);
        Ok(())
    }

    pub fn interlaced(&self) -> bool {
        let progressive = |s: &Vec<u8>| H264Sequence::parse(s).is_some_and(|s| s.progressive);
        !self.sequences.iter().all(progressive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nals(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|u| [&(u.len() as u32).to_be_bytes(), *u].concat())
            .collect()
    }

    #[test]
    fn only_idr_pictures_start_an_h264_copy() {
        let h264 = Codec::H264 {
            length: 4,
            in_band: false,
        };
        assert!(starts_clean(h264, &nals(&[&[6, 1], &[0x65, 1, 2]])));
        // An I-frame that is not IDR, whatever the container's keyframe flag says.
        assert!(!starts_clean(h264, &nals(&[&[0x41, 1, 2]])));
        let in_band = Codec::H264 {
            length: 4,
            in_band: true,
        };
        assert!(!starts_clean(in_band, &nals(&[&[0x65, 1]])));
        assert!(starts_clean(
            in_band,
            &nals(&[&[0x67, 1], &[0x68, 1], &[0x65, 1]])
        ));
    }

    #[test]
    fn packets_must_be_filled_exactly() {
        let h264 = Codec::H264 {
            length: 4,
            in_band: false,
        };
        let good = nals(&[&[0x65, 1, 2]]);
        assert!(well_formed(h264, &good));
        assert!(!well_formed(h264, &good[..good.len() - 1]));
        assert!(!well_formed(h264, &[&good[..], &[0]].concat()));
        assert!(!well_formed(h264, &[]));
        // An OBU whose size runs past the packet.
        assert!(!well_formed(Codec::Av1, &[0x32, 5, 0x10]));
    }

    #[test]
    fn av1_starts_at_a_shown_key_frame_with_its_sequence_header() {
        // 1080p 8-bit BT.709 as OBS records it with AMD's encoder (whose size field is padded to
        // two bytes), and the same from SVT-AV1.
        let amd = [
            0x0a, 0x8c, 0x00, 0x00, 0x00, 0x00, 0x4a, 0xab, 0xbf, 0xc3, 0x7e, 0x80, 0x13, 0xe8,
            0x02,
        ];
        let svt = [
            0x0a, 0x0f, 0x02, 0x00, 0x00, 0x4a, 0x95, 0x5d, 0xfe, 0x1b, 0x80, 0x5f, 0x02, 0x02,
            0x02, 0x02, 0x08,
        ];
        let expected = Av1Sequence {
            profile: 0,
            level: 9,
            size: (1920, 1080),
            bit_depth: 8,
            chroma: (false, 1, 1),
            color: (2, 2, 2, false),
        };
        let key = [&amd[..], &[0x32, 2, 0x10, 0]].concat();
        assert_eq!(av1_sequence(&key).as_ref(), Some(&expected));
        assert!(starts_clean(Codec::Av1, &key));
        let other = av1_sequence(&[&svt[..], &[0x32, 2, 0x10, 0]].concat()).unwrap();
        assert!(other.joins(&expected));
        let hdr = Av1Sequence {
            bit_depth: 10,
            color: (9, 16, 9, false),
            ..expected.clone()
        };
        assert!(!hdr.joins(&expected));
        let sdr = Av1Sequence {
            color: (1, 1, 1, false),
            ..expected
        };
        let wide = Av1Sequence {
            color: (9, 16, 9, false),
            ..sdr.clone()
        };
        assert!(!sdr.joins(&wide));
        // An inter frame after the header, a hidden key frame, and a key frame without a header.
        assert!(!starts_clean(
            Codec::Av1,
            &[&amd[..], &[0x32, 2, 0x30, 0]].concat()
        ));
        assert!(!starts_clean(
            Codec::Av1,
            &[&amd[..], &[0x32, 2, 0x00, 0]].concat()
        ));
        assert!(!starts_clean(Codec::Av1, &[0x32, 2, 0x10, 0]));
    }

    // The contents of `avcC` as FFmpeg writes them with x264, for 1080p60 in BT.709.
    const PLAIN: &str = "0164002affe1001e\
        6764002aacd940780227e5c05a808080a0000003002000000f01e30632c001000668ebe3cb22c0fdf8f800";
    // The number 1, and no colours.
    const NUMBERED: &str = "0164002affe1001b\
        6764002a4b36501e0089f97011000003000100000300780f183196010006684abe3cb22cfdf8f800";
    const BASELINE: &str = "0142c02affe1001a\
        6742c02ad900780227e5c044000003000400000301e03c60c92001000568cb83cb20";
    const INTERLACED: &str = "0164003effe1001a\
        6764003eacd94078044fde0220000003002000000f03e3c7b2c001000668fba3cb22c0fdf8f800";
    const TEN_BITS: &str = "016e002affe1001b\
        676e002aa6cd940780227e5c0440000003004000001e03c60c658001000668ebe3cb22c0fdfafa00";
    const FULL_RANGE: &str = "0164002affe1001b\
        6764002aacd940780227e5c05b20000003002000000f01e30632c001000668ebe3cb22c0fdf8f800";
    const SMALL: &str = "01640020ffe10019\
        67640020acd9405005bb0110000003001000000780f183196001000668ebe3cb22c0fdf8f800";
    /// By AMD's encoder, with the constraint flags of the profile.
    const AMD: &str = "0164042affe10010\
        6764042aacd140780227e5807844232c01000468ee3cb0fdf8f800";

    fn hex(text: &str) -> Vec<u8> {
        let byte = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
        (0..text.len()).step_by(2).map(byte).collect()
    }

    fn avc(text: &str) -> AvcConfig {
        AvcConfig::parse(&hex(text)).unwrap()
    }

    #[test]
    fn h264_parameter_sets_say_what_the_pictures_are() {
        let sequence = |text| H264Sequence::parse(&avc(text).sequences[0]).unwrap();
        let plain = H264Sequence {
            id: 0,
            profile: 100,
            format: (1, 0, 0, 0),
            size: (120, 68, [0, 0, 0, 4]),
            progressive: true,
            color: (1, 1, 1, false),
            ranged: true,
        };
        assert_eq!(sequence(PLAIN), plain);
        let bare = H264Sequence {
            color: (2, 2, 2, false),
            ranged: false,
            ..plain
        };
        assert_eq!(sequence(AMD), bare);
        assert_eq!(
            sequence(NUMBERED),
            H264Sequence {
                id: 1,
                ..bare.clone()
            }
        );
        assert_eq!(
            sequence(BASELINE),
            H264Sequence {
                profile: 66,
                ..bare.clone()
            }
        );
        assert_eq!(
            sequence(TEN_BITS),
            H264Sequence {
                profile: 110,
                format: (1, 0, 2, 2),
                ..bare.clone()
            }
        );
        assert_eq!(sequence(SMALL).size, (80, 45, [0; 4]));
        assert!(sequence(FULL_RANGE).color.3);
        assert!(avc(FULL_RANGE).ranged() && !avc(AMD).ranged());
        for text in [
            PLAIN, NUMBERED, BASELINE, INTERLACED, TEN_BITS, FULL_RANGE, SMALL, AMD,
        ] {
            assert_eq!(avc(text).write(), hex(text));
            assert_eq!(avc(text).interlaced(), text == INTERLACED, "{text}");
        }
        // Cut off in the middle of a set.
        assert!(AvcConfig::parse(&hex(PLAIN)[..20]).is_none());
    }

    #[test]
    fn colors_agree_unless_both_name_different_ones() {
        let bt709 = (1, 1, 1, false);
        assert!(same_color(bt709, bt709));
        assert!(same_color(bt709, (2, 2, 2, false)));
        assert!(same_color((0, 0, 1, false), (2, 2, 1, false)));
        assert!(!same_color((0, 0, 1, false), (0, 0, 6, false)));
        assert!(!same_color(bt709, (9, 16, 9, false)));
        assert!(!same_color(bt709, (1, 1, 1, true)));
    }

    #[test]
    fn one_track_holds_h264_of_two_encoders_with_different_numbers() {
        assert_eq!(avc(PLAIN).free_id(), Some(1));
        assert_eq!(avc(NUMBERED).free_id(), Some(0));
        let mut both = avc(PLAIN);
        both.join(&avc(NUMBERED)).unwrap();
        assert_eq!((both.sequences.len(), both.pictures.len()), (2, 2));
        assert_eq!(AvcConfig::parse(&both.write()), Some(both.clone()));
        assert_eq!(both.free_id(), Some(2));
        // Once is enough.
        let once = both.clone();
        both.join(&avc(NUMBERED)).unwrap();
        assert_eq!(both, once);

        for other in [SMALL, TEN_BITS, INTERLACED, FULL_RANGE] {
            let e = avc(PLAIN).join(&avc(other)).unwrap_err();
            assert_eq!(e, "the encoded part has another picture format", "{other}");
        }
        // A decoder that was set up for less can't be given more.
        assert!(avc(BASELINE).join(&avc(NUMBERED)).is_err());
        let e = avc(PLAIN).join(&avc(AMD)).unwrap_err();
        assert_eq!(e, "parameter sets with the same number");
    }

    #[test]
    fn parameter_sets_in_the_packets_must_not_replace_others() {
        let picture = &[0x65, 1, 2][..];
        let (plain, amd) = (avc(PLAIN), avc(AMD));
        assert!(!plain.replaced_by(&nals(&[picture])));
        assert!(!plain.replaced_by(&nals(&[&plain.sequences[0], &plain.pictures[0], picture])));
        assert!(plain.replaced_by(&nals(&[&amd.sequences[0], &plain.pictures[0], picture])));
        assert!(plain.replaced_by(&nals(&[&plain.sequences[0], &amd.pictures[0], picture])));
        assert!(!avc(NUMBERED).replaced_by(&nals(&[&amd.sequences[0], &amd.pictures[0], picture])));
    }
}
