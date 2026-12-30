//! Camera RAW files (Canon CR3 / CR2, Nikon NEF, Sony ARW, Fujifilm RAF, Olympus / OM
//! System ORF, Panasonic RW2, DNG, ...): the JPEG pictures the camera put into them.
//!
//! The RAW data itself is not developed. A camera stores the picture it shows on its own
//! screen in the file, in two or three sizes; only the bytes of the one that fits are
//! read (a thumbnail: about 64 KB of a 30 MB file). Only where a file has none that can
//! be used is it handed to the system whole (macOS; `thumb::full`, `thumb::view`).
//!
//! - CR3 is made of boxes like an MP4: `THMB` (160 px) and the camera's data in `moov`,
//!   `PRVW` (1620 px) in a box of its own, the full-size JPEG as the first track.
//! - RAF starts with a table that says where its JPEG is.
//! - Nearly all others are TIFF files (some with another number in the header): their
//!   directories say where the pictures are.
//!
//! The pictures lie in the file as the sensor saw them; which way is up is said once,
//! for the whole file.
//!
//! Every read is checked against the size of the file, and what is found is only taken
//! for a picture if it starts like a JPEG that can be decoded (RAW data may be packed as
//! a JPEG of another sort).

use crate::reader::Source;
use std::io;

/// Extensions listed as RAW (lower case).
pub const EXTENSIONS: [&str; 24] = [
    "cr3", "cr2", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "rwl", "dng", "pef", "srw", "3fr", "fff", "iiq", "x3f", "erf", "mrw", "dcr", "kdc", "gpr",
];

/// First read: covers the directories and the smallest picture of most files.
const HEAD: usize = 64 * 1024;
/// No embedded picture is taken to be larger.
const MAX_PICTURE: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Form {
    Jpeg,
    /// 8-bit RGB, uncompressed (the small picture of a NEF)
    Rgb,
}

/// A picture in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pic {
    pub off: u64,
    pub len: u64,
    /// as stored; 0: not known (yet)
    pub w: u32,
    pub h: u32,
    pub form: Form,
}

impl Pic {
    pub fn long(&self) -> u32 {
        self.w.max(self.h)
    }
}

#[derive(Debug, Default)]
pub struct Info {
    /// EXIF orientation of the whole file, if it says
    pub orientation: Option<u32>,
    pub taken: Option<String>,
    /// size of the photo (before it is turned)
    pub dims: Option<(u32, u32)>,
    /// smallest (in bytes) first
    pub pics: Vec<Pic>,
}

/// Reads where the pictures are. `None`: not a RAW file we understand.
pub fn info(src: &mut Source) -> io::Result<Option<Info>> {
    let head = src.read_range(0, HEAD)?;
    let mut out = Info::default();
    if head.get(4..12) == Some(b"ftypcrx ") {
        cr3(src, &mut out)?;
    } else if head.starts_with(b"FUJIFILMCCD-RAW ") && head.len() >= 92 {
        let u = |o: usize| u32::from_be_bytes(head[o..o + 4].try_into().unwrap()) as u64;
        out.pics.push(Pic { off: u(84), len: u(88), w: 0, h: 0, form: Form::Jpeg });
    } else if !tiff(src, 0, src.size, &mut out)? {
        return Ok(None);
    }
    // Only what is whole in the file (a copy cut short has the small ones still).
    let size = src.size;
    out.pics.retain(|p| p.len > 64 && p.len <= MAX_PICTURE && p.off.checked_add(p.len).is_some_and(|e| e <= size));
    out.pics.sort_by_key(|p| (p.len, p.off));
    out.pics.dedup_by_key(|p| p.off);
    Ok(Some(out))
}

/// The size of a picture, read from its own header. False: not one we can decode.
pub fn check(src: &mut Source, p: &mut Pic) -> io::Result<bool> {
    if p.form == Form::Rgb {
        return Ok(true);
    }
    if src.read_range(p.off, 2)? != [0xFF, 0xD8] {
        return Ok(false);
    }
    let mut pos = 2u64;
    for _ in 0..200 {
        let h = src.read_range(p.off + pos, 10)?;
        if h.len() < 10 || h[0] != 0xFF || pos + 10 > p.len {
            return Ok(false);
        }
        match h[1] {
            0xFF => {
                pos += 1; // (fill byte)
                continue;
            }
            // Baseline, extended, progressive. (C3: lossless, that is the RAW data.)
            0xC0..=0xC2 => {
                (p.h, p.w) = (u16::from_be_bytes([h[5], h[6]]) as u32, u16::from_be_bytes([h[7], h[8]]) as u32);
                return Ok(h[4] == 8 && p.w > 0 && p.h > 0 && matches!(h[9], 1 | 3));
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xD9 | 0xDA => return Ok(false),
            _ => {}
        }
        pos += 2 + (u16::from_be_bytes([h[2], h[3]]) as u64).max(2);
    }
    Ok(false)
}

// ---------------------------------------------------------------- CR3

struct Bx {
    typ: [u8; 4],
    /// after the header
    body: u64,
    end: u64,
}

/// The box at `pos`, if it lies inside `end`.
fn bx(src: &mut Source, pos: u64, end: u64) -> io::Result<Option<Bx>> {
    let h = src.read_range(pos, 16)?;
    if h.len() < 8 {
        return Ok(None);
    }
    let typ: [u8; 4] = h[4..8].try_into().unwrap();
    let (head, size) = match u32::from_be_bytes(h[..4].try_into().unwrap()) as u64 {
        0 => (8, end.saturating_sub(pos)),
        1 if h.len() == 16 => (16, u64::from_be_bytes(h[8..].try_into().unwrap())),
        n => (8, n),
    };
    if pos + head > end {
        return Ok(None); // (its head alone is longer than what it is in)
    }
    let stop = pos.checked_add(size).filter(|&e| size >= head && e <= end);
    // (the last one may be cut off: what is there of it)
    Ok(Some(Bx { typ, body: pos + head, end: stop.unwrap_or(end) }))
}

fn children(src: &mut Source, start: u64, end: u64) -> io::Result<Vec<Bx>> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end && out.len() < 64 {
        let Some(b) = bx(src, pos, end)? else { break };
        if b.end <= pos {
            break;
        }
        pos = b.end;
        out.push(b);
    }
    Ok(out)
}

const CANON: [u8; 16] = [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];
const PREVIEW: [u8; 16] = [0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16];

fn cr3(src: &mut Source, out: &mut Info) -> io::Result<()> {
    let size = src.size;
    let mut pos = 0;
    for _ in 0..16 {
        let Some(b) = bx(src, pos, size)? else { break };
        match &b.typ {
            b"moov" => {
                for c in children(src, b.body, b.end)? {
                    match &c.typ {
                        b"uuid" if src.read_range(c.body, 16)? == CANON => canon(src, &c, out)?,
                        b"trak" if !out.pics.iter().any(|p| p.w == 0) => track(src, &c, out)?,
                        _ => {}
                    }
                }
            }
            // (8 bytes, then a box)
            b"uuid" if src.read_range(b.body, 16)? == PREVIEW => {
                if let Some(p) = bx(src, b.body + 24, b.end)?.filter(|p| &p.typ == b"PRVW") {
                    jpeg_in(src, &p, out)?;
                }
            }
            b"mdat" => break, // (the pictures' data: nothing more to look for)
            _ => {}
        }
        if b.end <= pos || b.end >= size {
            break;
        }
        pos = b.end;
    }
    Ok(())
}

/// Canon's part of `moov`: `CMT1` (TIFF: which way is up, size), `CMT2` (EXIF), `THMB`.
fn canon(src: &mut Source, b: &Bx, out: &mut Info) -> io::Result<()> {
    for c in children(src, b.body + 16, b.end)? {
        match &c.typ {
            b"CMT1" | b"CMT2" => {
                tiff(src, c.body, c.end - c.body, out)?;
            }
            b"THMB" => jpeg_in(src, &c, out)?,
            _ => {}
        }
    }
    Ok(())
}

/// `THMB` and `PRVW`: a few numbers (which differ a little), then the JPEG to the end.
fn jpeg_in(src: &mut Source, b: &Bx, out: &mut Info) -> io::Result<()> {
    let h = src.read_range(b.body, 40)?;
    if let Some(at) = h.windows(3).position(|x| x == [0xFF, 0xD8, 0xFF]) {
        let off = b.body + at as u64;
        let mut p = Pic { off, len: b.end.saturating_sub(off), w: 0, h: 0, form: Form::Jpeg };
        if check(src, &mut p)? {
            out.pics.push(p);
        }
    }
    Ok(())
}

/// The first sample of a track. (The first track is the full-size JPEG; the others
/// hold the RAW data.)
fn track(src: &mut Source, trak: &Bx, out: &mut Info) -> io::Result<()> {
    let (mut at, mut upto) = (trak.body, trak.end);
    for want in [b"mdia", b"minf", b"stbl"] {
        let Some(b) = children(src, at, upto)?.into_iter().find(|b| &b.typ == want) else { return Ok(()) };
        (at, upto) = (b.body, b.end);
    }
    let (mut off, mut len) = (0, 0);
    for b in children(src, at, upto)? {
        let h = src.read_range(b.body, 16)?;
        if h.len() < 12 {
            continue;
        }
        let u = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap()) as u64;
        match &b.typ {
            // One size for all, or a list of sizes.
            b"stsz" => len = if u(4) != 0 { u(4) } else if h.len() == 16 { u(12) } else { 0 },
            b"stco" => off = u(8),
            b"co64" if h.len() == 16 => off = u(8) << 32 | u(12),
            _ => {}
        }
    }
    if off > 0 && len > 0 {
        out.pics.push(Pic { off, len, w: 0, h: 0, form: Form::Jpeg });
    }
    Ok(())
}

// ---------------------------------------------------------------- TIFF

struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    /// where its value is, from the start of the file
    at: u64,
}

struct Tiff {
    base: u64,
    /// end of what belongs to it
    end: u64,
    le: bool,
}

impl Tiff {
    fn u16(&self, b: &[u8]) -> u16 {
        let x = [b[0], b[1]];
        if self.le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) }
    }
    fn u32(&self, b: &[u8]) -> u32 {
        let x = [b[0], b[1], b[2], b[3]];
        if self.le { u32::from_le_bytes(x) } else { u32::from_be_bytes(x) }
    }

    /// The directory at `off` (from the base): its entries and where the next one is.
    fn dir(&self, src: &mut Source, off: u64) -> io::Result<Option<(Vec<Entry>, u64)>> {
        let at = self.base.saturating_add(off);
        if off < 8 || at.saturating_add(2) > self.end {
            return Ok(None);
        }
        let c = src.read_range(at, 2)?;
        if c.len() < 2 {
            return Ok(None);
        }
        let n = self.u16(&c) as usize;
        if n == 0 || n > 512 {
            return Ok(None);
        }
        let b = src.read_range(at + 2, n * 12 + 4)?;
        let mut out = Vec::with_capacity(n);
        for (k, e) in b.chunks_exact(12).take(n).enumerate() {
            let (typ, count) = (self.u16(&e[2..]), self.u32(&e[4..]));
            let size = match typ {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                5 | 10 | 12 => 8,
                _ => 4,
            } * count as u64;
            let here = at + 2 + k as u64 * 12 + 8;
            let at = if size <= 4 { here } else { self.base + self.u32(&e[8..]) as u64 };
            out.push(Entry { tag: self.u16(e), typ, count, at });
        }
        let next = b.get(n * 12..n * 12 + 4).map_or(0, |x| self.u32(x) as u64);
        Ok(Some((out, next)))
    }

    /// Up to `max` numbers of an entry.
    fn numbers(&self, src: &mut Source, e: &Entry, max: usize) -> io::Result<Vec<u32>> {
        let n = (e.count as usize).min(max);
        Ok(match e.typ {
            3 => src.read_range(e.at, n * 2)?.chunks_exact(2).map(|b| self.u16(b) as u32).collect(),
            4 | 13 => src.read_range(e.at, n * 4)?.chunks_exact(4).map(|b| self.u32(b)).collect(),
            _ => vec![],
        })
    }
    fn number(&self, src: &mut Source, dir: &[Entry], tag: u16) -> io::Result<Option<u32>> {
        match dir.iter().find(|e| e.tag == tag && e.count == 1) {
            Some(e) => Ok(self.numbers(src, e, 1)?.first().copied()),
            None => Ok(None),
        }
    }
}

/// Walks the directories of a TIFF file (or a TIFF block at `base`). False: it is none.
fn tiff(src: &mut Source, base: u64, len: u64, out: &mut Info) -> io::Result<bool> {
    let h = src.read_range(base, 8)?;
    // (The number after the byte order is 42; Panasonic 0x55, Olympus "RO" / "RS".)
    let le = match h.get(..4) {
        Some(b"II*\0" | b"IIU\0" | b"IIRO" | b"IIRS") => true,
        Some(b"MM\0*" | b"MMOR") => false,
        _ => return Ok(false),
    };
    if h.len() < 8 {
        return Ok(false);
    }
    let t = Tiff { base, end: base.saturating_add(len).min(src.size), le };
    let mut todo = vec![(t.u32(&h[4..]) as u64, true)];
    let mut seen = Vec::new();
    let mut area = 0u64;
    while let Some((off, first)) = todo.pop() {
        if seen.contains(&off) || seen.len() >= 24 {
            continue;
        }
        seen.push(off);
        let Some((dir, next)) = t.dir(src, off)? else { continue };
        if first {
            out.orientation = t.number(src, &dir, 0x0112)?.filter(|o| (1..=8).contains(o)).or(out.orientation);
        }
        dates(src, &dir, out)?;
        if next != 0 {
            todo.push((next, false));
        }
        for e in dir.iter().filter(|e| e.tag == 0x014A) {
            todo.extend(t.numbers(src, e, 8)?.into_iter().map(|o| (o as u64, false)));
        }
        if let Some(d) = picture(src, &t, &dir, out)? {
            if d.0 as u64 * d.1 as u64 > area {
                area = d.0 as u64 * d.1 as u64;
                out.dims = Some(d);
            }
        }
        if let Some(o) = t.number(src, &dir, 0x8769)? {
            if let Some((exif, _)) = t.dir(src, o as u64)? {
                dates(src, &exif, out)?;
                if let (Some(w @ 1..), Some(h @ 1..)) = (t.number(src, &exif, 0xA002)?, t.number(src, &exif, 0xA003)?) {
                    (area, out.dims) = (u64::MAX, Some((w, h)));
                }
                if let Some(e) = exif.iter().find(|e| e.tag == 0x927C) {
                    maker_note(src, &t, e, out)?;
                }
            }
        }
    }
    Ok(true)
}

/// DateTimeOriginal, else DateTimeDigitized (never the date of the last change).
fn dates(src: &mut Source, dir: &[Entry], out: &mut Info) -> io::Result<()> {
    for tag in [0x9003, 0x9004] {
        if out.taken.is_none() {
            if let Some(e) = dir.iter().find(|e| e.tag == tag && e.typ == 2 && (19..=64).contains(&e.count)) {
                out.taken = crate::taken::exif(&src.read_range(e.at, e.count as usize)?);
            }
        }
    }
    Ok(())
}

/// The picture a directory describes, if it is one to look at, and the size it says.
fn picture(src: &mut Source, t: &Tiff, dir: &[Entry], out: &mut Info) -> io::Result<Option<(u32, u32)>> {
    let mut num = |tag| t.number(src, dir, tag);
    let dims = num(0x0100)?.zip(num(0x0101)?).filter(|d| d.0 > 0 && d.1 > 0);
    let mut add = |off: u32, len: u64, form| {
        let (w, h) = dims.filter(|_| form == Form::Rgb).unwrap_or_default();
        out.pics.push(Pic { off: t.base + off as u64, len, w, h, form });
    };
    if let (Some(o), Some(l)) = (num(0x0201)?, num(0x0202)?) {
        add(o, l as u64, Form::Jpeg);
    }
    // In one piece only.
    if let (Some(o), Some(l)) = (num(0x0111)?, num(0x0117)?) {
        match (num(0x0103)?, num(0x0106)?) {
            // (32803 / 34892: RAW data, packed the same way)
            (Some(6 | 7), p) if !matches!(p, Some(32803 | 34892)) => add(o, l as u64, Form::Jpeg),
            (Some(1), Some(2)) if num(0x0115)? == Some(3) && dims.is_some_and(|(w, h)| w as u64 * h as u64 * 3 == l as u64 && w <= 1024) => add(o, l as u64, Form::Rgb),
            _ => {}
        }
    }
    // Panasonic: a whole JPEG file as the value of an entry.
    if let Some(e) = dir.iter().find(|e| e.tag == 0x002E && e.typ == 7) {
        out.pics.push(Pic { off: e.at, len: e.count as u64, w: 0, h: 0, form: Form::Jpeg });
    }
    Ok(dims)
}

/// Pictures that only the camera maker's own data point to.
fn maker_note(src: &mut Source, t: &Tiff, e: &Entry, out: &mut Info) -> io::Result<()> {
    let h = src.read_range(e.at, 18)?;
    if h.len() < 18 {
        return Ok(());
    }
    // Olympus: directory 0x2020 has the place and the length of the preview.
    let olympus = match () {
        _ if h.starts_with(b"OLYMPUS\0") => Some((e.at, 12)),
        _ if h.starts_with(b"OM SYSTEM\0") => Some((e.at, 16)),
        _ if h.starts_with(b"OLYMP\0") => Some((t.base, e.at - t.base + 8)),
        _ => None,
    };
    if let Some((base, first)) = olympus {
        let m = Tiff { base, end: t.end, le: t.le };
        let Some((dir, _)) = m.dir(src, first)? else { return Ok(()) };
        if let Some(x) = dir.iter().find(|x| x.tag == 0x0100 && x.typ == 7) {
            out.pics.push(Pic { off: x.at, len: x.count as u64, w: 0, h: 0, form: Form::Jpeg });
        }
        let mut found = (m.number(src, &dir, 0x0088)?, m.number(src, &dir, 0x0089)?);
        if let Some(s) = dir.iter().find(|x| x.tag == 0x2020) {
            // (as a number, or as a block of its own)
            let off = m.numbers(src, s, 1)?.first().map_or(s.at.saturating_sub(base), |&o| o as u64);
            if let Some((set, _)) = m.dir(src, off)? {
                found = (m.number(src, &set, 0x0101)?, m.number(src, &set, 0x0102)?);
            }
        }
        if let (Some(o), Some(l)) = found {
            out.pics.push(Pic { off: base + o as u64, len: l as u64, w: 0, h: 0, form: Form::Jpeg });
        }
    }
    // Nikon: a TIFF block of its own, with a directory for the preview.
    if h.starts_with(b"Nikon\0\x02") {
        let base = e.at + 10;
        let m = Tiff { base, end: t.end, le: h[10] == b'I' };
        let Some((dir, _)) = m.dir(src, m.u32(&h[14..]) as u64)? else { return Ok(()) };
        if let Some(o) = m.number(src, &dir, 0x0011)? {
            if let Some((p, _)) = m.dir(src, o as u64)? {
                picture(src, &m, &p, out)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::listing::{image_kind, Kind};
    use crate::thumb::{self, tests::exif_jpeg};
    use image::{Rgb, RgbImage};
    use std::sync::Arc;

    const DATE: &str = "2024:08:01 12:34:56";

    fn jpeg(img: &RgbImage) -> Vec<u8> {
        let mut b = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b, 90).encode_image(img).unwrap();
        b
    }
    /// Green, the upper left quarter red (which way is up can be seen); `bars`: black
    /// above and below, as cameras fill up a 4:3 picture.
    fn shot(w: u32, h: u32, bars: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| match y {
            _ if y < bars || y >= h - bars => Rgb([0, 0, 0]),
            _ if x < w / 2 && y < h / 2 => Rgb([220, 20, 20]),
            _ => Rgb([20, 200, 20]),
        })
    }
    fn bx(t: &[u8; 4], body: &[&[u8]]) -> Vec<u8> {
        let body = body.concat();
        [&((body.len() + 8) as u32).to_be_bytes()[..], t, &body].concat()
    }
    /// Entries: (tag, type, count, value), little-endian.
    fn dir(entries: &[(u16, u16, u32, u32)], next: u32) -> Vec<u8> {
        let mut b = (entries.len() as u16).to_le_bytes().to_vec();
        for (tag, typ, n, v) in entries {
            b.extend([&tag.to_le_bytes()[..], &typ.to_le_bytes(), &n.to_le_bytes(), &v.to_le_bytes()].concat());
        }
        b.extend(next.to_le_bytes());
        b
    }

    /// Like a CR3 as cameras write it: THMB with bars, PRVW, a full-size JPEG as the
    /// first track, then "RAW data". `table`: sizes as a list (newer cameras).
    pub fn cr3(orientation: u32, table: bool) -> Vec<u8> {
        let small = jpeg(&shot(160, 120, 6));
        let middle = jpeg(&shot(1620, 1080, 0));
        let large = jpeg(&shot(2400, 1600, 0));
        let cmt1 = [b"II*\0\x08\0\0\0".to_vec(), dir(&[(0x0100, 4, 1, 2400), (0x0101, 4, 1, 1600), (0x0112, 3, 1, orientation)], 0)].concat();
        let cmt2 = [b"II*\0\x08\0\0\0".to_vec(), dir(&[(0x9003, 2, 20, 26)], 0), DATE.as_bytes().to_vec(), vec![0]].concat();
        let thmb = bx(b"THMB", &[&[0; 4], &[0, 160, 0, 120], &(small.len() as u32).to_be_bytes(), &[0, 1, 0, 0], &small]);
        let canon = bx(b"uuid", &[&CANON, &bx(b"CNCV", &[b"CanonCR3"]), &bx(b"CMT1", &[&cmt1]), &bx(b"CMT2", &[&cmt2]), &thmb]);
        let n = (large.len() as u32).to_be_bytes();
        let moov = |at: u32| {
            let size = if table { [&[0; 8][..], &[0, 0, 0, 1], &n].concat() } else { [&[0; 4][..], &n, &[0, 0, 0, 1]].concat() };
            let trak = |off: u32, size: &[u8]| {
                let co = bx(b"co64", &[&[0; 4], &[0, 0, 0, 1], &[0; 4], &off.to_be_bytes()]);
                bx(b"trak", &[&bx(b"tkhd", &[&[0; 20]]), &bx(b"mdia", &[&bx(b"minf", &[&bx(b"stbl", &[&bx(b"stsz", &[size]), &co])])])])
            };
            bx(b"moov", &[&canon, &bx(b"mvhd", &[&[0; 20]]), &trak(at, &size), &trak(at + large.len() as u32, &[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1])])
        };
        let prvw = bx(b"PRVW", &[&[0; 6], &[0, 1, 0x06, 0x54, 0x04, 0x38, 0, 1], &(middle.len() as u32).to_be_bytes(), &middle]);
        let front = [bx(b"ftyp", &[b"crx \0\0\0\x01crx isom"]), moov(0), bx(b"uuid", &[&PREVIEW, &[0, 0, 0, 0, 0, 0, 0, 1], &prvw])].concat();
        let front = [&front[..24], &moov(front.len() as u32 + 8), &front[24 + moov(0).len()..]].concat();
        [front, bx(b"mdat", &[&large, &[0x5A; 400_000]])].concat()
    }

    /// Like a NEF / ARW / DNG: a small JPEG, a large one in a directory of its own, and
    /// RAW data packed as a (lossless) JPEG.
    pub fn tiff_raw(orientation: u32) -> Vec<u8> {
        let small = jpeg(&shot(160, 120, 6));
        let large = jpeg(&shot(2400, 1600, 0));
        let raw = [&[0xFF, 0xD8, 0xFF, 0xC3, 0, 11, 14, 8, 0, 8, 0, 1, 0, 0x11, 0][..], &[0x5A; 200_000]].concat();
        let (d0, ex, sub, d1, d2) = (8u32, 200u32, 300u32, 400u32, 600u32);
        let at = 1000u32;
        let (o1, o2) = (at + small.len() as u32, at + (small.len() + large.len()) as u32);
        let mut f = b"II*\0\x08\0\0\0".to_vec();
        let mut put = |off: u32, b: &[u8]| {
            f.resize(f.len().max(off as usize), 0);
            f.extend_from_slice(b);
        };
        put(d0, &dir(&[(0x0112, 3, 1, orientation), (0x014A, 4, 2, sub), (0x0201, 4, 1, at), (0x0202, 4, 1, small.len() as u32), (0x8769, 4, 1, ex)], 0));
        put(ex, &dir(&[(0x9003, 2, 20, 230)], 0));
        put(230, &[DATE.as_bytes(), &[0]].concat());
        put(sub, &[d1.to_le_bytes(), d2.to_le_bytes()].concat());
        put(d1, &dir(&[(0x0100, 4, 1, 2400), (0x0101, 4, 1, 1600), (0x0103, 3, 1, 7), (0x0106, 3, 1, 6), (0x0111, 4, 1, o1), (0x0117, 4, 1, large.len() as u32)], 0));
        put(d2, &dir(&[(0x0100, 4, 1, 2416), (0x0101, 4, 1, 1608), (0x0103, 3, 1, 7), (0x0106, 3, 1, 32803), (0x0111, 4, 1, o2), (0x0117, 4, 1, raw.len() as u32)], 0));
        put(at, &[small, large, raw].concat());
        f
    }

    /// Like a RAF: a table, then a JPEG file with its own EXIF part and thumbnail.
    fn raf(orientation: u16) -> Vec<u8> {
        let mut j = exif_jpeg(&shot(1920, 1280, 0), orientation, Some(DATE), Some(&jpeg(&shot(160, 120, 6))));
        j.resize(j.len().max(200_000), 0);
        let mut f = b"FUJIFILMCCD-RAW 0201".to_vec();
        f.resize(84, 0);
        f.extend(148u32.to_be_bytes());
        f.extend((j.len() as u32).to_be_bytes());
        f.resize(148, 0);
        f.extend(j);
        f.extend([0x5A; 300_000]);
        f
    }

    struct F(std::path::PathBuf);
    impl Drop for F {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).ok();
        }
    }
    fn file(b: &[u8]) -> F {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("ppt-raw-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::write(&p, b).unwrap();
        F(p)
    }
    fn open(f: &F) -> Source {
        Source::open(&f.0, Arc::default()).unwrap()
    }
    /// Where the red corner is, (right, down), and that nothing of the bars is left.
    fn corner(img: &RgbImage) -> (bool, bool) {
        let (w, h) = img.dimensions();
        let is = |x: u32, y: u32| img.get_pixel(x, y).0;
        let red: Vec<_> = [(false, false), (true, false), (false, true), (true, true)]
            .into_iter()
            .filter(|&(r, d)| {
                let p = is(if r { w - 5 } else { 4 }, if d { h - 5 } else { 4 });
                assert!(p[0] > 100 || p[1] > 100, "a black bar: {p:?}");
                p[0] > 120 && p[1] < 100
            })
            .collect();
        assert_eq!(red.len(), 1, "{red:?}");
        red[0]
    }

    #[test]
    fn pictures_are_upright_in_the_right_size_with_little_read() {
        // Where the upper left corner goes when the photo is turned.
        let turned = [(1, (false, false)), (3, (true, true)), (6, (true, false)), (8, (false, true))];
        for (o, at) in turned {
            for (name, f, middle) in [("cr3", cr3(o, false), 1620), ("cr3 (list)", cr3(o, true), 1620), ("tiff", tiff_raw(o), 2400), ("raf", raf(o as u16), 1920)] {
                let f = file(&f);
                let up = |w: u32, h: u32| if o > 4 { (h, w) } else { (w, h) };
                let mut s = open(&f);
                let t = thumb::fast(&mut s, Kind::Raw).unwrap().expect(name);
                let (w, h) = up(t.w, t.h);
                assert_eq!((w, h.abs_diff(107) <= 1, t.taken.as_deref()), (160, true, Some("2024-08-01 12:34:56")), "{name} {o}");
                assert!(s.bytes_read <= 160 * 1024, "{name}: {} read", s.bytes_read);
                assert_eq!(corner(&image::load_from_memory(&t.jpeg).unwrap().to_rgb8()), at, "{name} {o}");
                let v = thumb::view(&mut open(&f), Kind::Raw, 512).unwrap();
                assert_eq!((v.dimensions(), corner(&v)), (up(512, 341), at), "{name} {o}");
                // The large view: the largest there is, never enlarged.
                let v = thumb::view(&mut open(&f), Kind::Raw, 4096).unwrap();
                let (w, _) = up(v.width(), v.height());
                assert_eq!((w, corner(&v)), (if name.starts_with("cr3") { 2400 } else { middle }, at), "{name} {o}");
                assert_eq!(thumb::taken_only(&mut open(&f), Kind::Raw).unwrap(), "2024-08-01 12:34:56", "{name}");
            }
        }
    }

    /// The preview takes the middle picture, not the full-size one.
    #[test]
    fn cr3_sizes() {
        let f = file(&cr3(1, false));
        let i = info(&mut open(&f)).unwrap().unwrap();
        assert_eq!((i.pics.len(), i.dims, i.orientation), (3, Some((2400, 1600)), Some(1)));
        let read = |max| {
            let mut s = open(&f);
            thumb::view(&mut s, Kind::Raw, max).unwrap();
            s.bytes_read
        };
        assert!(read(1024) < read(2048));
    }

    #[test]
    fn names() {
        for n in ["IMG_0001.CR3", "img_0001.cr3", "a.Cr2", "a.NEF", "a.arw", "a.RAF", "a.orf", "a.rw2", "a.DNG", "a.pef", "a.srw"] {
            assert_eq!(image_kind(n), Some(Kind::Raw), "{n}");
        }
        assert_eq!(image_kind("a.raw.txt"), None);
    }

    /// Broken and cut files: an answer (or an error), never a panic; a file cut short
    /// still shows what is whole in it.
    #[test]
    fn broken_files() {
        let mut seed = 7u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize
        };
        for good in [cr3(6, false), tiff_raw(8), raf(3)] {
            for _ in 0..150 {
                let mut b = good.clone();
                // (mostly where the structure is)
                for _ in 0..6 {
                    let n = if rnd() % 4 > 0 { 1500 } else { b.len() };
                    let k = rnd() % n;
                    b[k] = rnd() as u8;
                }
                let f = file(&b);
                if let Some(mut i) = info(&mut open(&f)).unwrap() {
                    for p in &mut i.pics {
                        check(&mut open(&f), p).unwrap();
                    }
                }
                let _ = thumb::fast(&mut open(&f), Kind::Raw);
            }
            for cut in [0, 3, 8, 20, 90, 400, 5000] {
                let _ = thumb::fast(&mut open(&file(&good[..cut])), Kind::Raw);
            }
        }
        // Before the full-size picture: the other two are there.
        let b = cr3(1, false);
        let f = file(&b[..b.len() - 430_000]);
        assert!(thumb::fast(&mut open(&f), Kind::Raw).unwrap().is_some());
        assert_eq!(thumb::view(&mut open(&f), Kind::Raw, 4096).unwrap().width(), 1620);
        // Nothing in it: said so, not made up.
        let f = file(b"II*\0\x08\0\0\0\0\0\0\0\0\0");
        assert!(thumb::fast(&mut open(&f), Kind::Raw).unwrap().is_none());
        assert!(matches!(thumb::full(&mut open(&f), Kind::Raw), Err(thumb::Error::Decode(_))));
    }

    /// Real files, only read: PPT_RAW is a folder of RAW files, all of which should show.
    #[test]
    fn real_files() {
        let Ok(d) = std::env::var("PPT_RAW") else { return };
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if image_kind(&n) != Some(Kind::Raw) {
                continue;
            }
            let mut s = Source::open(&e.path(), Arc::default()).unwrap();
            let t = thumb::fast(&mut s, Kind::Raw).unwrap();
            println!("{n}: {:?}, {} KB read", t.map(|t| (t.w, t.h, t.taken)), s.bytes_read / 1024);
        }
    }

    /// Sizes that lie: Canon's box shorter than its own head (the head may be 8 or 16
    /// bytes long), and boxes inside that end before they begin.
    #[test]
    fn boxes_shorter_than_their_heads() {
        let b = |typ: &[u8; 4], size: u32, body: &[u8]| [&size.to_be_bytes()[..], typ, body].concat();
        for big in [0u64, 8, 15, 16, 17, u64::MAX] {
            for inner in [b"CMT1", b"CMT2", b"THMB"] {
                let c = [&b(inner, 1, &big.to_be_bytes())[..], &[0; 24]].concat();
                for cut in [8, 12, 15, 16, 20, 40] {
                    let c = &c[..cut.min(c.len())];
                    let uuid = b(b"uuid", 24 + c.len() as u32, &[&CANON[..], c].concat());
                    let moov = b(b"moov", 8 + uuid.len() as u32, &uuid);
                    // (more of the file after them)
                    let _ = info(&mut open(&file(&[&b(b"ftyp", 24, b"crx \0\0\0\x01crx isom")[..], &moov, &[0; 64]].concat())));
                }
            }
        }
    }
}
