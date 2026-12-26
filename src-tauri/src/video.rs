//! Videos (MOV / MP4 / M4V): duration and one still frame, reading as little as possible.
//!
//! A video file is mostly `mdat` (the frames); the index (`moov`) says where each
//! frame is. We:
//!
//! 1. walk the top-level boxes (one small read each; `moov` is often at the end),
//! 2. read `moov` (tens of KB for a short clip),
//! 3. find the first key frame of the video track and read just that frame,
//! 4. for HEVC (iPhone): wrap frame + decoder settings as a tiny HEIC still and let
//!    the OS decoder make the thumbnail (same as for HEIC photos).
//!
//! Only reads the source file.

use crate::heif::{be16, be32, ben, boxes};
use crate::reader::Source;
use std::io;

/// Bigger `moov` boxes (very long recordings) are not read.
pub const MAX_MOOV: u64 = 8 * 1024 * 1024;
/// Bigger key frames are not read.
/// (A 4K ProRes frame of an iPhone is about 4 MB, more with noise.)
pub const MAX_FRAME: u64 = 12 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct VideoInfo {
    pub duration_ms: u64,
    /// Sample entry type of the video track, e.g. `hvc1`, `avc1`.
    pub codec: [u8; 4],
    pub width: u32,
    pub height: u32,
    /// Clockwise rotation from the track matrix (0, 90, 180, 270), applied after `mirror`.
    pub rotation: u16,
    /// Flipped left-right (selfie-style recordings), before the rotation.
    pub mirror: bool,
    /// Decoder configuration box (`hvcC` / `avcC`) including its 8-byte header.
    pub config: Vec<u8>,
    /// The whole sample entry box (with its header): what the system's decoder is set up with.
    pub entry: Vec<u8>,
    /// (offset, size) of the first key frame in the file.
    pub keyframe: Option<(u64, u64)>,
    /// When it was recorded (see `crate::taken`); None = not recorded.
    pub taken: Option<String>,
}

fn child<'a>(b: &'a [u8], typ: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(b).into_iter().find(|(t, _, _)| t == typ).map(|(_, s, e)| &b[s..e])
}

fn path<'a>(b: &'a [u8], p: &[&[u8; 4]]) -> Option<&'a [u8]> {
    p.iter().try_fold(b, |b, t| child(b, t))
}

/// Finds the top-level `moov` box: (payload offset, payload length).
fn find_moov(src: &mut Source) -> io::Result<Option<(u64, u64)>> {
    let mut pos = 0u64;
    for _ in 0..32 {
        let h = src.read_range(pos, 16)?;
        if h.len() < 8 {
            break;
        }
        let mut size = be32(&h, 0).unwrap() as u64;
        let mut hdr = 8;
        if size == 1 {
            size = ben(&h, 8, 8).unwrap_or(0);
            hdr = 16;
        } else if size == 0 {
            size = src.size.saturating_sub(pos);
        }
        if size < hdr {
            break;
        }
        if &h[4..8] == b"moov" {
            return Ok(Some((pos + hdr, size - hdr)));
        }
        let Some(next) = pos.checked_add(size) else { break };
        pos = next;
    }
    Ok(None)
}

/// Reads the index and returns what we need. `Ok(None)` = not a video we understand.
pub fn probe(src: &mut Source) -> io::Result<Option<VideoInfo>> {
    let Some((start, len)) = find_moov(src)? else { return Ok(None) };
    if len > MAX_MOOV {
        return Ok(None);
    }
    let moov = src.read_range(start, len as usize)?;
    Ok(parse_moov(&moov))
}

/// The identifier a Live Photo's video shares with its photo.
pub fn live_id(src: &mut Source) -> io::Result<Option<String>> {
    let Some((start, len)) = find_moov(src)? else { return Ok(None) };
    if len > MAX_MOOV {
        return Ok(None); // (hours long: not a Live Photo)
    }
    let moov = src.read_range(start, len as usize)?;
    let metas = [child(&moov, b"meta"), path(&moov, &[b"udta", b"meta"])];
    let id = metas.into_iter().flatten().find_map(|m| mdta_value(m, b"com.apple.quicktime.content.identifier"));
    Ok(id.map(|v| String::from_utf8_lossy(v).trim_matches(['\0', ' ']).to_string()).filter(|s| !s.is_empty()))
}

pub fn parse_moov(moov: &[u8]) -> Option<VideoInfo> {
    let mvhd = child(moov, b"mvhd")?;
    let (timescale, duration) = match mvhd.first()? {
        1 => (be32(mvhd, 20)? as u64, ben(mvhd, 24, 8)?),
        _ => (be32(mvhd, 12)? as u64, be32(mvhd, 16)? as u64),
    };
    let duration_ms = if timescale > 0 { duration.saturating_mul(1000) / timescale } else { 0 };
    for (t, s, e) in boxes(moov) {
        if &t != b"trak" {
            continue;
        }
        let trak = &moov[s..e];
        // (A track without a handler is not the video; the video may still follow.)
        let Some(hdlr) = path(trak, &[b"mdia", b"hdlr"]) else { continue };
        if hdlr.get(8..12) != Some(b"vide") {
            continue;
        }
        let stbl = path(trak, &[b"mdia", b"minf", b"stbl"])?;
        let stsd = child(stbl, b"stsd")?;
        // FullBox(4) + entry_count(4), then the first sample entry box.
        let entry_box = stsd.get(8..)?;
        let (codec, es, ee) = boxes(entry_box).into_iter().next()?;
        let entry = &entry_box[es..ee];
        let whole = entry_box[es.checked_sub(8)?..ee].to_vec();
        // VisualSampleEntry: 6 reserved + 2 index + 16 pre-defined, then width/height.
        let width = be16(entry, 24)?;
        let height = be16(entry, 26)?;
        let config = boxes(entry.get(78..)?)
            .into_iter()
            .find(|(t, _, _)| t == b"hvcC" || t == b"avcC")
            .map(|(_, s, e)| entry[78 + s - 8..78 + e].to_vec())
            .unwrap_or_default();
        let (rotation, mirror) = child(trak, b"tkhd").map(orientation_of).unwrap_or((0, false));
        let keyframe = keyframe(stbl);
        let taken = taken_of(moov, mvhd);
        return Some(VideoInfo { duration_ms, codec, width, height, rotation, mirror, config, entry: whole, keyframe, taken });
    }
    None
}

/// Recording time, best first: Apple's `com.apple.quicktime.creationdate` (local wall
/// clock), `©day` in `udta` (Android/cameras; UTC if it ends in Z), then the
/// `mvhd` creation time (UTC; many cameras write their local time there instead, so
/// it comes last). All of it is inside `moov`, which is read anyway.
fn taken_of(moov: &[u8], mvhd: &[u8]) -> Option<String> {
    let text = |v: &[u8]| std::str::from_utf8(v).ok().and_then(crate::taken::iso);
    // iPhones put the keys in moov/meta; other writers (e.g. ffmpeg) in moov/udta/meta.
    let metas = [child(moov, b"meta"), path(moov, &[b"udta", b"meta"])];
    if let Some(t) = metas.into_iter().flatten().find_map(|m| mdta_value(m, b"com.apple.quicktime.creationdate").and_then(text)) {
        return Some(t);
    }
    if let Some(day) = child(moov, b"udta").and_then(|u| child(u, b"\xA9day")) {
        // QuickTime text: 2-byte length, 2-byte language, then the text.
        if let Some(t) = be16(day, 0).and_then(|n| day.get(4..4 + n as usize)).and_then(text) {
            return Some(t);
        }
    }
    let secs = match mvhd.first()? {
        1 => ben(mvhd, 4, 8)?,
        _ => be32(mvhd, 4)? as u64,
    };
    crate::taken::quicktime_secs(secs)
}

/// Value of one key in a QuickTime `mdta` metadata box (`keys` + `ilst`).
fn mdta_value<'a>(meta: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    // QuickTime's `meta` has no version/flags; the ISO one has 4 bytes of them.
    let meta = if meta.get(4..8) == Some(b"hdlr") { meta } else { meta.get(4..)? };
    let keys = child(meta, b"keys")?;
    let n = be32(keys, 4)?;
    let mut o = 8usize;
    let mut index = None;
    for i in 1..=n.min(1024) {
        let size = be32(keys, o)? as usize;
        if size < 8 {
            return None;
        }
        if keys.get(o + 8..o + size)? == key {
            index = Some(i);
            break;
        }
        o += size;
    }
    let index = index?;
    let ilst = child(meta, b"ilst")?;
    let (_, s, e) = boxes(ilst).into_iter().find(|(t, _, _)| u32::from_be_bytes(*t) == index)?;
    let data = child(&ilst[s..e], b"data")?;
    // type indicator (4) + locale (4), then the value.
    data.get(8..)
}

/// Orientation from the tkhd matrix `{a b u / c d v / x y w}` (points are row
/// vectors: p' = p·M). Only right angles, optionally mirrored: a mirrored matrix
/// is a left-right flip followed by the rotation of `[-a -b / c d]`.
fn orientation_of(tkhd: &[u8]) -> (u16, bool) {
    let off = if tkhd.first() == Some(&1) { 4 + 8 + 8 + 4 + 4 + 8 } else { 4 + 4 + 4 + 4 + 4 + 4 };
    // + reserved(8) + layer(2) + alt group(2) + volume(2) + reserved(2)
    let m = off + 16;
    let v = |k: usize| be32(tkhd, m + 4 * k).map(|x| (x as i32).signum());
    let (Some(a), Some(b), Some(c), Some(d)) = (v(0), v(1), v(3), v(4)) else { return (0, false) };
    let mirror = a * d - b * c < 0;
    let (a, b) = if mirror { (-a, -b) } else { (a, b) };
    let rotation = match (a, b) {
        (0, 1) => 90,
        (-1, 0) => 180,
        (0, -1) => 270,
        _ => 0,
    };
    (rotation, mirror)
}

/// Location of the first sync sample (or the first sample if every sample is a sync sample).
fn keyframe(stbl: &[u8]) -> Option<(u64, u64)> {
    let sample = match child(stbl, b"stss") {
        Some(stss) if be32(stss, 4)? > 0 => be32(stss, 8)?, // 1-based
        _ => 1,
    };
    let stsz = child(stbl, b"stsz")?;
    let fixed = be32(stsz, 4)?;
    let count = be32(stsz, 8)?;
    if sample == 0 || sample > count {
        return None;
    }
    let size_of = |n: u32| -> Option<u64> {
        if fixed != 0 {
            Some(fixed as u64)
        } else {
            be32(stsz, 12 + 4 * (n as usize - 1)).map(|s| s as u64)
        }
    };
    // Chunk offsets.
    let (chunks, wide) = match (child(stbl, b"stco"), child(stbl, b"co64")) {
        (Some(c), _) => (c, false),
        (None, Some(c)) => (c, true),
        _ => return None,
    };
    let nchunks = be32(chunks, 4)?;
    let chunk_off = |c: u32| -> Option<u64> {
        if c == 0 || c > nchunks {
            return None;
        }
        if wide {
            ben(chunks, 8 + 8 * (c as usize - 1), 8)
        } else {
            be32(chunks, 8 + 4 * (c as usize - 1)).map(|o| o as u64)
        }
    };
    // Sample-to-chunk runs: (first_chunk, samples_per_chunk).
    let stsc = child(stbl, b"stsc")?;
    let runs: Vec<(u32, u32)> = (0..be32(stsc, 4)? as usize)
        .map_while(|i| Some((be32(stsc, 8 + 12 * i)?, be32(stsc, 12 + 12 * i)?)))
        .collect();
    let mut first_sample = 1u32; // first sample in the current chunk
    for (k, &(first_chunk, per)) in runs.iter().enumerate() {
        let next_chunk = runs.get(k + 1).map_or(nchunks + 1, |r| r.0);
        if per == 0 || next_chunk <= first_chunk {
            return None;
        }
        let n = next_chunk - first_chunk;
        let in_run = n.checked_mul(per)?;
        if sample < first_sample.checked_add(in_run)? {
            let idx = (sample - first_sample) / per;
            let chunk = first_chunk + idx;
            let first_in_chunk = first_sample + idx * per;
            let before = sample - first_in_chunk; // samples before ours in its chunk
            let off = chunk_off(chunk)?;
            let off = if fixed != 0 {
                off.checked_add((fixed as u64).checked_mul(before as u64)?)?
            } else {
                // Each size is read from the index itself, so a real file can't have
                // more than it holds; a bogus one must not make us loop for long.
                if before > 1_000_000 {
                    return None;
                }
                (first_in_chunk..sample).try_fold(off, |o, s| o.checked_add(size_of(s)?))?
            };
            return Some((off, size_of(sample)?));
        }
        first_sample = first_sample.checked_add(in_run)?;
    }
    None
}

/// Key frame as a one-image HEIF file the OS decoder can make a thumbnail from.
pub fn frame_as_heic(info: &VideoInfo, frame: &[u8]) -> Option<Vec<u8>> {
    let item_type = match (&info.codec, info.config.get(4..8)) {
        (b"hvc1" | b"hev1", Some(b"hvcC")) => b"hvc1",
        (b"avc1" | b"avc3", Some(b"avcC")) => b"avc1",
        _ => return None,
    };
    let mut ispe = vec![0, 0, 0, 0];
    ispe.extend_from_slice(&info.width.to_be_bytes());
    ispe.extend_from_slice(&info.height.to_be_bytes());
    let mut ispe_box = Vec::new();
    crate::heif::put_box(&mut ispe_box, b"ispe", &ispe);
    let mut props = vec![info.config.clone(), ispe_box];
    props.extend(frame_transforms(info).into_iter().map(crate::heif::transform_box));
    Some(crate::heif::build_heif(item_type, &props, frame))
}

/// How to turn the decoded frame upright, as HEIF steps in order: mirror first,
/// then rotate. imir 1 = left-right flip (checked against ImageIO with a real clip:
/// [imir 1, irot] == rotate(flip_left_right(frame))); irot turns counter-clockwise.
pub fn frame_transforms(info: &VideoInfo) -> Vec<crate::heif::Transform> {
    use crate::heif::Transform;
    let mut t = Vec::new();
    if info.mirror {
        t.push(Transform::Mirror(1));
    }
    if info.rotation != 0 {
        t.push(Transform::Rotate(((360 - info.rotation) / 90 % 4) as u8));
    }
    t
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
}

impl Codec {
    /// Stored (negated) in the cache when this computer had no decoder for it, so
    /// such videos are tried again once one is installed (see `thumb::frame_version`).
    pub fn missing_code(self) -> i64 {
        match self {
            Codec::H264 => -1,
            Codec::Hevc => -2,
        }
    }
}

/// Motion JPEG whose frames are plain JPEG pictures.
pub fn is_motion_jpeg(info: &VideoInfo) -> bool {
    matches!(&info.codec, b"jpeg" | b"mjpa" | b"dmb1")
}

pub fn codec_of(info: &VideoInfo) -> Option<Codec> {
    match (&info.codec, info.config.get(4..8)) {
        (b"avc1" | b"avc3", Some(b"avcC")) => Some(Codec::H264),
        (b"hvc1" | b"hev1", Some(b"hvcC")) => Some(Codec::Hevc),
        _ => None,
    }
}

/// The key frame as an Annex B stream (start codes), with the parameter sets from
/// the `avcC` / `hvcC` box in front: what a decoder such as Media Foundation's
/// takes. `None` if the configuration or the frame is malformed.
pub fn annexb(info: &VideoInfo, frame: &[u8]) -> Option<(Codec, Vec<u8>)> {
    const START: [u8; 4] = [0, 0, 0, 1];
    let codec = codec_of(info)?;
    let c = info.config.get(8..)?;
    let mut out = Vec::with_capacity(frame.len() + 256);
    let mut put = |nal: &[u8]| {
        out.extend_from_slice(&START);
        out.extend_from_slice(nal);
    };
    let len_size;
    match codec {
        Codec::H264 => {
            len_size = (*c.get(4)? & 3) as usize + 1;
            let mut o = 5;
            let sps = (*c.get(o)? & 0x1F) as usize;
            o += 1;
            for _ in 0..sps {
                let n = crate::heif::be16(c, o)? as usize;
                put(c.get(o + 2..o + 2 + n)?);
                o += 2 + n;
            }
            let pps = *c.get(o)? as usize;
            o += 1;
            for _ in 0..pps {
                let n = crate::heif::be16(c, o)? as usize;
                put(c.get(o + 2..o + 2 + n)?);
                o += 2 + n;
            }
        }
        Codec::Hevc => {
            len_size = (*c.get(21)? & 3) as usize + 1;
            let arrays = *c.get(22)? as usize;
            let mut o = 23;
            for _ in 0..arrays {
                let n_nalus = crate::heif::be16(c, o + 1)? as usize;
                o += 3;
                for _ in 0..n_nalus {
                    let n = crate::heif::be16(c, o)? as usize;
                    put(c.get(o + 2..o + 2 + n)?);
                    o += 2 + n;
                }
            }
        }
    }
    // The frame: length-prefixed NAL units.
    let mut o = 0;
    while o < frame.len() {
        let n = crate::heif::ben(frame, o, len_size)? as usize;
        o += len_size;
        put(frame.get(o..o.checked_add(n)?)?);
        o += n;
    }
    Some((codec, out))
}

/// Bits per sample of the video: 8, or 10 for HEVC Main 10 (iPhone HDR clips) and
/// H.264 High 10.
pub fn bit_depth(info: &VideoInfo) -> u8 {
    let c = info.config.get(8..).unwrap_or_default();
    match codec_of(info) {
        // hvcC: bitDepthLumaMinus8 in the low 3 bits of byte 17.
        Some(Codec::Hevc) => c.get(17).map_or(8, |b| 8 + (b & 7)),
        // avcC: profile 110 (High 10) and up carry 10-bit pictures.
        Some(Codec::H264) if c.get(1).is_some_and(|&p| p >= 110) => 10,
        _ => 8,
    }
}

/// A decoded 4:2:0 picture as a decoder hands it out: `fw`×`fh` luma lines, then
/// half as many lines of interleaved U/V. NV12 has one byte per sample; P010
/// (`wide`) two, little-endian, with the value in the high bits.
#[derive(Debug, Clone, Copy)]
pub struct Yuv420 {
    pub fw: u32,
    pub fh: u32,
    pub wide: bool,
}

/// The part of the decoded frame that is the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A decoded 4:2:0 picture (`pitch` bytes per line) as RGB, cropped to `area`.
/// `None` if the buffer is too small for the format or the area lies outside it.
/// Big pictures are sampled at every 2nd/4th/… pixel, keeping both sides at least
/// twice the thumbnail size (the thumbnail is scaled down properly afterwards).
/// Colours: BT.709 from 720 lines up, BT.601 below; limited range. 10-bit (HDR)
/// pictures use their top 8 bits with the same formula: roughly right, not tone-mapped.
pub fn yuv420_to_rgb(data: &[u8], pitch: usize, f: Yuv420, area: Area) -> Option<image::RgbImage> {
    let bps = if f.wide { 2 } else { 1 };
    // Even crop origin, so each pixel's U/V pair is its own.
    let (x0, y0) = (area.x & !1, area.y & !1);
    let (w, h) = (area.w.min(f.fw.checked_sub(x0)?), area.h.min(f.fh.checked_sub(y0)?));
    if w == 0 || h == 0 || pitch < (f.fw as usize).next_multiple_of(2) * bps {
        return None;
    }
    let lines = f.fh as usize + (f.fh as usize).div_ceil(2);
    if data.len() < pitch.checked_mul(lines)? {
        return None;
    }
    let min_side = 2 * crate::thumb::MAX_SIZE;
    let mut k = 1u32;
    while w / (k * 2) >= min_side && h / (k * 2) >= min_side {
        k *= 2;
    }
    let (ow, oh) = (w / k, h / k);
    // (Cr→R, Cb→G, Cr→G, Cb→B) in 1/1024 units, for limited-range input.
    let (crr, cbg, crg, cbb) = if f.fh >= 720 { (1836, 218, 546, 2163) } else { (1634, 401, 832, 2066) };
    let uv = &data[pitch * f.fh as usize..];
    // The top 8 bits of a sample (P010: the high byte, little-endian).
    let at = |b: &[u8], i: usize| b[i * bps + bps - 1] as i32;
    let mut out = image::RgbImage::new(ow, oh);
    for oy in 0..oh {
        let y = (y0 + oy * k) as usize;
        let (luma, chroma) = (&data[y * pitch..], &uv[(y / 2) * pitch..]);
        for ox in 0..ow {
            let x = (x0 + ox * k) as usize;
            let l = (at(luma, x) - 16) * 1192; // 255/219 in 1/1024 units
            let (cb, cr) = (at(chroma, x & !1) - 128, at(chroma, (x & !1) + 1) - 128);
            let px = |v: i32| ((v + 512) >> 10).clamp(0, 255) as u8;
            out.put_pixel(ox, oy, image::Rgb([px(l + crr * cr), px(l - cbg * cb - crg * cr), px(l + cbb * cb)]));
        }
    }
    Some(out)
}

/// Reads the first key frame. `Ok(None)` if there is none we can read cheaply.
pub fn read_keyframe(src: &mut Source, info: &VideoInfo) -> io::Result<Option<Vec<u8>>> {
    let Some((off, len)) = info.keyframe else { return Ok(None) };
    if len == 0 || len > MAX_FRAME || off.saturating_add(len) > src.size {
        return Ok(None);
    }
    Ok(Some(src.read_range(off, len as usize)?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::heif::put_box;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn full_box(typ: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
        let mut b = vec![version, 0, 0, 0];
        b.extend_from_slice(body);
        let mut out = Vec::new();
        put_box(&mut out, typ, &b);
        out
    }
    fn boxed(typ: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        put_box(&mut out, typ, &parts.concat());
        out
    }
    fn u32s(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_be_bytes()).collect()
    }

    /// A small MOV-like file: `mdat` (frames) first, `moov` (index) at the end, like
    /// phone recordings. 3 chunks of 2 samples; sync samples 3 and 5.
    /// Returns (file, offset of sample 3, size of sample 3).
    #[test]
    fn recording_time() {
        let mvhd_at = |secs: u32| full_box(b"mvhd", 0, &u32s(&[secs, secs, 600, 6000]));
        // mvhd only: an instant (UTC).
        let mvhd = mvhd_at((1_722_483_296u64 + 2_082_844_800) as u32);
        let mut moov = mvhd.clone();
        assert_eq!(taken_of(&moov, &mvhd[8..]).as_deref(), Some("@1722483296"));
        // 0 = no clock.
        let zero = mvhd_at(0);
        assert_eq!(taken_of(&zero, &zero[8..]), None);
        // ©day (Android): Z = UTC instant.
        let mut day = 24u16.to_be_bytes().to_vec();
        day.extend_from_slice(&[0x15, 0xC7]);
        day.extend_from_slice(b"2024-08-01T03:34:56.000Z");
        let mut udta = Vec::new();
        put_box(&mut udta, b"\xA9day", &day);
        put_box(&mut moov, b"udta", &udta);
        assert_eq!(taken_of(&moov, &mvhd[8..]).as_deref(), Some("@1722483296"));
        // Apple's creation date wins: local wall clock, offset dropped.
        let key = b"com.apple.quicktime.creationdate";
        let mut keys = vec![0, 0, 0, 0, 0, 0, 0, 2];
        for k in [&b"com.apple.quicktime.make"[..], key] {
            keys.extend_from_slice(&((k.len() + 8) as u32).to_be_bytes());
            keys.extend_from_slice(b"mdta");
            keys.extend_from_slice(k);
        }
        let mut ilst = Vec::new();
        for (i, v) in [(1u32, &b"Apple"[..]), (2, b"2024-08-01T12:34:56+0900")] {
            let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
            data.extend_from_slice(v);
            let mut item = Vec::new();
            put_box(&mut item, b"data", &data);
            put_box(&mut ilst, &i.to_be_bytes(), &item);
        }
        let mut meta = Vec::new();
        put_box(&mut meta, b"hdlr", &[0u8; 25]);
        put_box(&mut meta, b"keys", &keys);
        put_box(&mut meta, b"ilst", &ilst);
        // Also where ffmpeg writes them: moov/udta/meta (an ISO meta, with version/flags).
        let mut udta2 = Vec::new();
        put_box(&mut udta2, b"meta", &[&[0u8, 0, 0, 0][..], &meta].concat());
        let mut moov2 = zero.clone();
        put_box(&mut moov2, b"udta", &udta2);
        assert_eq!(taken_of(&moov2, &zero[8..]).as_deref(), Some("2024-08-01 12:34:56"));
        put_box(&mut moov, b"meta", &meta);
        assert_eq!(taken_of(&moov, &mvhd[8..]).as_deref(), Some("2024-08-01 12:34:56"));
        // Broken metadata never panics.
        for cut in 0..moov.len() {
            let _ = taken_of(&moov[..cut], &mvhd[8..]);
            let mut bad = moov.clone();
            bad[cut] ^= 0x5A;
            let _ = taken_of(&bad, &mvhd[8..]);
        }
    }

    pub(crate) fn sample_video(mdat_len: usize, rotation_90: bool, co64: bool) -> (Vec<u8>, u64, u64) {
        let sizes = [100u32, 200, 300, 400, 500, 600];
        let mut ftyp = Vec::new();
        put_box(&mut ftyp, b"ftyp", b"qt  \0\0\0\0qt  ");
        let mut mdat_body = vec![0u8; mdat_len];
        let data_start = (ftyp.len() + 8) as u64;
        // chunk offsets inside mdat
        let chunk_rel = [0u64, 1000, 3000];
        for (i, &c) in chunk_rel.iter().enumerate() {
            let mut o = c as usize;
            for s in &sizes[i * 2..i * 2 + 2] {
                for b in &mut mdat_body[o..o + *s as usize] {
                    *b = (*s / 100) as u8;
                }
                o += *s as usize;
            }
        }
        let mut mdat = Vec::new();
        put_box(&mut mdat, b"mdat", &mdat_body);

        let mvhd = full_box(b"mvhd", 0, &u32s(&[0, 0, 600, 600 * 83 + 300]));
        // tkhd v0: times, id, reserved, duration, reserved(8), layer/alt/vol/res(8), matrix
        let (a, b) = if rotation_90 { (0u32, 0x0001_0000u32) } else { (0x0001_0000, 0) };
        let c = if rotation_90 { (-0x0001_0000i32) as u32 } else { 0 };
        let d = if rotation_90 { 0 } else { 0x0001_0000 };
        let mut tk = u32s(&[0, 0, 1, 0, 0, 0, 0, 0, 0]);
        tk.extend(u32s(&[a, b, 0, c, d, 0, 0, 0, 0x4000_0000]));
        tk.extend(u32s(&[1920 << 16, 1080 << 16]));
        let tkhd = full_box(b"tkhd", 0, &tk);
        let mut hd = vec![0u8; 4];
        hd.extend_from_slice(b"vide");
        hd.extend_from_slice(&[0u8; 13]);
        let hdlr = full_box(b"hdlr", 0, &hd);
        // avc1 sample entry with an avcC child
        let mut entry = vec![0u8; 6];
        entry.extend_from_slice(&[0, 1]);
        entry.extend_from_slice(&[0u8; 16]);
        entry.extend_from_slice(&1920u16.to_be_bytes());
        entry.extend_from_slice(&1080u16.to_be_bytes());
        entry.extend_from_slice(&[0u8; 50]);
        assert_eq!(entry.len(), 78);
        put_box(&mut entry, b"avcC", &[1, 0x64, 0, 0x28, 0xFF, 0xE0, 0x00]);
        let mut sample_entry = Vec::new();
        put_box(&mut sample_entry, b"avc1", &entry);
        let mut sd = u32s(&[1]);
        sd.extend(sample_entry);
        let stsd = full_box(b"stsd", 0, &sd);
        let stss = full_box(b"stss", 0, &u32s(&[2, 3, 5]));
        let mut sz = u32s(&[0, 6]);
        sz.extend(u32s(&sizes));
        let stsz = full_box(b"stsz", 0, &sz);
        let stsc = full_box(b"stsc", 0, &u32s(&[1, 1, 2, 1]));
        let chunks = if co64 {
            let mut v = u32s(&[3]);
            for c in chunk_rel {
                v.extend((data_start + c).to_be_bytes());
            }
            full_box(b"co64", 0, &v)
        } else {
            let mut v = vec![3u32];
            v.extend(chunk_rel.iter().map(|c| (data_start + c) as u32));
            full_box(b"stco", 0, &u32s(&v))
        };
        let stbl = boxed(b"stbl", &[stsd, stss, stsz, stsc, chunks]);
        let minf = boxed(b"minf", &[stbl]);
        let mdhd = full_box(b"mdhd", 0, &u32s(&[0, 0, 600, 0, 0]));
        let mdia = boxed(b"mdia", &[mdhd, hdlr, minf]);
        let trak = boxed(b"trak", &[tkhd, mdia]);
        let moov = boxed(b"moov", &[mvhd, trak]);
        let file = [ftyp, mdat, moov].concat();
        (file, data_start + 1000, 300)
    }

    fn open(bytes: &[u8], name: &str) -> (Source, std::path::PathBuf) {
        let p = std::env::temp_dir().join(format!("pv-video-{name}-{}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        (Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap(), p)
    }

    #[test]
    fn finds_duration_rotation_and_first_keyframe() {
        for co64 in [false, true] {
            let (file, off, len) = sample_video(8 << 20, true, co64);
            let (mut src, p) = open(&file, &format!("probe{co64}"));
            let info = probe(&mut src).unwrap().unwrap();
            assert_eq!(info.duration_ms, 83_500);
            assert_eq!(&info.codec, b"avc1");
            assert_eq!((info.width, info.height, info.rotation), (1920, 1080, 90));
            assert_eq!(info.config.get(4..8), Some(&b"avcC"[..]));
            assert_eq!(info.keyframe, Some((off, len)));
            let frame = read_keyframe(&mut src, &info).unwrap().unwrap();
            assert_eq!(frame, vec![3u8; 300], "sample 3 is the first sync sample");
            // An 8 MB file: only the box headers, the index and the frame are read.
            assert!(src.bytes_read < 100 * 1024, "read {} bytes", src.bytes_read);
            let still = frame_as_heic(&info, &frame).unwrap();
            assert_eq!(&still[4..12], b"ftypavci");
            std::fs::remove_file(p).ok();
        }
    }

    /// A track that does not say what it holds is passed over, not the end of the search.
    #[test]
    fn tracks_without_a_handler_are_passed_over() {
        let (file, off, len) = sample_video(8192, false, false);
        let moov_at = file.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let mut moov = Vec::new();
        put_box(&mut moov, b"trak", &boxed(b"mdia", &[full_box(b"mdhd", 0, &u32s(&[0, 0, 600, 0, 0]))]));
        moov.extend_from_slice(&file[moov_at + 8..]);
        assert_eq!(parse_moov(&moov).unwrap().keyframe, Some((off, len)));
    }

    /// Frames of 4K ProRes (over 4 MB) are read; something far larger is not.
    #[test]
    fn large_frames_are_read_up_to_a_limit() {
        let (file, _, _) = sample_video(8192, false, false);
        let moov_at = file.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let mut info = parse_moov(&file[moov_at + 8..]).unwrap();
        let (mut src, p) = open(&vec![7u8; 14 << 20], "large");
        info.keyframe = Some((0, 10 << 20));
        assert_eq!(read_keyframe(&mut src, &info).unwrap().map(|f| f.len()), Some(10 << 20));
        info.keyframe = Some((0, 13 << 20));
        assert!(read_keyframe(&mut src, &info).unwrap().is_none());
        std::fs::remove_file(p).ok();
    }

    #[test]
    fn broken_videos_do_not_panic() {
        let (file, _, _) = sample_video(8192, false, false);
        let moov_at = file.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let moov = &file[moov_at + 8..];
        assert_eq!(parse_moov(moov).unwrap().rotation, 0);
        // Every truncation and some corruption of the index.
        for cut in 0..moov.len() {
            let _ = parse_moov(&moov[..cut]);
        }
        for i in 0..moov.len() {
            let mut m = moov.to_vec();
            m[i] ^= 0xA5;
            let _ = parse_moov(&m);
            m[i] = 0xFF;
            let _ = parse_moov(&m);
        }
        // Not a video at all / empty.
        let (mut src, p) = open(b"hello, not a video", "junk");
        assert!(probe(&mut src).unwrap().is_none());
        std::fs::remove_file(p).ok();
        let (mut src, p) = open(b"", "empty");
        assert!(probe(&mut src).unwrap().is_none());
        std::fs::remove_file(p).ok();
    }

    fn tkhd_with(m: [i32; 4]) -> Vec<u8> {
        let [a, b, c, d] = m;
        let mut tk = u32s(&[0, 0, 1, 0, 0, 0, 0, 0, 0]);
        tk.extend(u32s(&[a as u32, b as u32, 0, c as u32, d as u32, 0, 0, 0, 0x4000_0000]));
        let full = full_box(b"tkhd", 0, &tk);
        full[8..].to_vec()
    }

    #[test]
    fn orientation_with_and_without_mirroring() {
        const ONE: i32 = 0x0001_0000;
        assert_eq!(orientation_of(&tkhd_with([ONE, 0, 0, ONE])), (0, false));
        assert_eq!(orientation_of(&tkhd_with([0, ONE, -ONE, 0])), (90, false));
        assert_eq!(orientation_of(&tkhd_with([-ONE, 0, 0, -ONE])), (180, false));
        assert_eq!(orientation_of(&tkhd_with([0, -ONE, ONE, 0])), (270, false));
        // Left-right flip only (front camera), and flip + 90°.
        assert_eq!(orientation_of(&tkhd_with([-ONE, 0, 0, ONE])), (0, true));
        assert_eq!(orientation_of(&tkhd_with([0, -ONE, -ONE, 0])), (90, true));
        assert_eq!(orientation_of(&tkhd_with([ONE, 0, 0, -ONE])), (180, true));
        // The still gets the flip first, then the rotation.
        let (file, _, _) = sample_video(8192, true, false);
        let moov_at = file.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let mut info = parse_moov(&file[moov_at + 8..]).unwrap();
        info.mirror = true;
        let heif = frame_as_heic(&info, b"frame").unwrap();
        let at = |t: &[u8]| heif.windows(4).position(|w| w == t).unwrap();
        assert!(at(b"imir") < at(b"irot"));
        assert_eq!(heif[at(b"imir") + 4], 1, "left-right");
    }

    /// A bogus index must not make us count through billions of samples.
    #[test]
    fn huge_sample_numbers_are_cheap() {
        let stbl = |fixed: u32, sample: u32, per: u32| -> Vec<u8> {
            let stss = full_box(b"stss", 0, &u32s(&[1, sample]));
            let stsz = full_box(b"stsz", 0, &u32s(&[fixed, u32::MAX]));
            let stsc = full_box(b"stsc", 0, &u32s(&[1, 1, per, 1]));
            let stco = full_box(b"stco", 0, &u32s(&[1, 1000]));
            [stss, stsz, stsc, stco].concat()
        };
        let t = std::time::Instant::now();
        // Fixed-size samples: computed, not counted.
        assert_eq!(keyframe(&stbl(100, 4_000_000_000, 4_000_000_000)), Some((1000 + 100 * 3_999_999_999, 100)));
        // Variable sizes with no table behind them: gives up at once.
        assert_eq!(keyframe(&stbl(0, 4_000_000_000, 4_000_000_000)), None);
        assert!(t.elapsed() < std::time::Duration::from_millis(200), "{:?}", t.elapsed());
    }

    /// Fragmented MP4 and the like: no duration in the index means "unknown", not 0:00.
    #[test]
    fn zero_duration_is_unknown() {
        let (mut file, _, _) = sample_video(8192, false, false);
        let at = file.windows(4).position(|w| w == b"mvhd").unwrap() + 4;
        file[at + 16..at + 20].copy_from_slice(&0u32.to_be_bytes()); // duration
        let (mut src, p) = open(&file, "nodur");
        assert_eq!(probe(&mut src).unwrap().unwrap().duration_ms, 0);
        let (mut src, _) = (Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap(), ());
        let (_, meta) = crate::thumb::video(&mut src).unwrap();
        assert_eq!(meta.dur, None);
        // Stored with a frame version all the same, so it is not tried again forever.
        assert!(meta.fver != 0);
        std::fs::remove_file(p).ok();
    }

    /// A tiny real clip from `assets/test` (made with ffmpeg from a 64×32 image whose
    /// quarters are red, blue / green, yellow): its info and its key frame.
    pub(crate) fn fixture(name: &str) -> (VideoInfo, Vec<u8>) {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/test").join(name);
        let mut src = Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap();
        let info = probe(&mut src).unwrap().unwrap();
        let frame = read_keyframe(&mut src, &info).unwrap().unwrap();
        (info, frame)
    }

    /// NAL unit types in an Annex B stream.
    fn nal_types(s: &[u8], hevc: bool) -> Vec<u8> {
        let mut t = Vec::new();
        let mut i = 0;
        while i + 4 < s.len() {
            if s[i..i + 4] == [0, 0, 0, 1] {
                t.push(if hevc { (s[i + 4] >> 1) & 0x3F } else { s[i + 4] & 0x1F });
                i += 4;
            } else {
                i += 1;
            }
        }
        t
    }

    #[test]
    fn real_clips_become_annexb_with_parameter_sets_first() {
        let (info, frame) = fixture("clip-h264.mp4");
        assert_eq!((info.width, info.height, info.rotation, info.mirror), (64, 32, 0, false));
        let (codec, s) = annexb(&info, &frame).unwrap();
        assert_eq!(codec, Codec::H264);
        let t = nal_types(&s, false);
        assert_eq!(&t[..2], &[7, 8], "SPS, PPS first: {t:?}");
        assert!(t.contains(&5), "an IDR slice: {t:?}");

        let (info, frame) = fixture("clip-hevc.mp4");
        let (codec, s) = annexb(&info, &frame).unwrap();
        assert_eq!(codec, Codec::Hevc);
        let t = nal_types(&s, true);
        assert_eq!(&t[..3], &[32, 33, 34], "VPS, SPS, PPS first: {t:?}");
        assert!(t.iter().any(|&x| (16..=21).contains(&x)), "an IRAP slice: {t:?}");

        // A frame whose length prefix runs past the end is refused.
        let (info, mut frame) = fixture("clip-h264.mp4");
        frame[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(annexb(&info, &frame).is_none());
    }

    #[test]
    fn frame_transforms_follow_the_track() {
        use crate::heif::Transform;
        let (info, _) = fixture("clip-h264-rot.mp4");
        assert_eq!(info.rotation, 270);
        assert_eq!(frame_transforms(&info), vec![Transform::Rotate(1)]);
        let mut i = info.clone();
        i.rotation = 90;
        i.mirror = true;
        assert_eq!(frame_transforms(&i), vec![Transform::Mirror(1), Transform::Rotate(3)]);
        i.rotation = 0;
        i.mirror = false;
        assert!(frame_transforms(&i).is_empty());
    }

    #[test]
    fn yuv420_converts_crops_and_refuses_short_buffers() {
        let nv12 = |fw, fh| Yuv420 { fw, fh, wide: false };
        let all = |w, h| Area { x: 0, y: 0, w, h };
        // 4x4 picture in a 6-wide pitch, cropped to 3x2: white luma, neutral chroma
        // on the left, red-ish chroma on the right.
        let pitch = 6usize;
        let mut d = vec![235u8; pitch * 4];
        d.extend_from_slice(&[128, 128, 90, 240, 0, 0, 128, 128, 90, 240, 0, 0]);
        let img = yuv420_to_rgb(&d, pitch, nv12(4, 4), all(3, 2)).unwrap();
        assert_eq!(img.dimensions(), (3, 2));
        assert_eq!(img.get_pixel(0, 0).0, [255, 255, 255]);
        let p = img.get_pixel(2, 1).0;
        assert!(p[0] == 255 && p[1] < 200 && p[2] < 255, "{p:?}");
        // The crop area moves the picture: from x 2 it starts with the red-ish part.
        let img = yuv420_to_rgb(&d, pitch, nv12(4, 4), Area { x: 2, y: 2, w: 2, h: 2 }).unwrap();
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(img.get_pixel(0, 0).0, p);
        assert!(yuv420_to_rgb(&d, pitch, nv12(4, 4), Area { x: 6, y: 0, w: 2, h: 2 }).is_none());
        assert!(yuv420_to_rgb(&d[..d.len() - 1], pitch, nv12(4, 4), all(3, 2)).is_none());
        assert!(yuv420_to_rgb(&d, 3, nv12(4, 4), all(3, 2)).is_none(), "pitch narrower than the picture");
        // Odd sizes: 5x3 needs 6 bytes per line (the last U/V pair) and 2 chroma lines.
        let odd = vec![128u8; 6 * 5];
        assert_eq!(yuv420_to_rgb(&odd, 6, nv12(5, 3), all(5, 3)).unwrap().dimensions(), (5, 3));
        assert!(yuv420_to_rgb(&odd[..25], 5, nv12(5, 3), all(5, 3)).is_none(), "no panic, refused");
        // P010: two bytes per sample, the value in the high byte.
        let mut p010 = Vec::new();
        for _ in 0..4 * 2 {
            p010.extend_from_slice(&[0x00, 235]); // luma lines: 2 lines x 4 samples
        }
        for _ in 0..4 {
            p010.extend_from_slice(&[0x00, 128]); // 1 chroma line: 2 U/V pairs
        }
        let img = yuv420_to_rgb(&p010, 8, Yuv420 { fw: 4, fh: 2, wide: true }, all(4, 2)).unwrap();
        assert_eq!(img.get_pixel(3, 1).0, [255, 255, 255]);
        // Big frames are sampled, both sides staying at least twice the thumbnail.
        let (bw, bh) = (3840u32, 2160u32);
        let big = vec![128u8; bw as usize * bh as usize * 3 / 2];
        let img = yuv420_to_rgb(&big, bw as usize, nv12(bw, bh), all(bw, bh)).unwrap();
        assert_eq!(img.dimensions(), (960, 540));
    }

    #[test]
    fn bit_depth_from_the_configuration() {
        assert_eq!(bit_depth(&fixture("clip-hevc.mp4").0), 8);
        assert_eq!(bit_depth(&fixture("clip-hevc10.mp4").0), 10);
        assert_eq!(bit_depth(&fixture("clip-h264.mp4").0), 8);
    }
}
