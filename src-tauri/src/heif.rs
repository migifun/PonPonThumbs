//! Minimal HEIF/HEIC container reader for "thumbnail only" access.
//!
//! iPhone HEIC files carry a small (≈320 px) HEVC-coded thumbnail item. ImageIO and
//! WIC would read the *whole* file to get it, so instead we:
//!
//! 1. read the `meta` box from the start of the file (≈30–40 KB),
//! 2. find the item that is a `thmb` (thumbnail) of the primary image,
//! 3. read just that item's bytes,
//! 4. wrap them in a tiny stand-alone HEIC file (thumbnail as the primary image),
//! 5. hand that to the OS decoder (which knows HEVC).
//!
//! Only reads the source file.

use crate::reader::Source;
use std::io;

const MAX_META: u64 = 4 * 1024 * 1024;
const MAX_THUMB_ITEM: u64 = 2 * 1024 * 1024;
/// Extents in one file's `iloc` boxes, all items and boxes together. Real files have one per item
/// (an iPhone photo: ~50 tiles + thumbnail + Exif). With offset/length sizes of 0 an
/// extent takes no bytes in the box, so without a limit a 1 KB file could make us
/// allocate hundreds of MB.
const MAX_EXTENTS: usize = 4096;
/// Bytes of property boxes copied for one item. Real ones are a few KB (hvcC, colr
/// with an ICC profile, ispe, ...). `ipma` may point at the same big property up to
/// 255 times, so this is checked before copying.
const MAX_ITEM_PROPS: usize = 1024 * 1024;

pub(crate) fn be16(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as u32)
}
pub(crate) fn be32(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}
fn byte(b: &[u8], o: usize) -> Option<u8> {
    b.get(o).copied()
}
pub(crate) fn ben(b: &[u8], o: usize, n: usize) -> Option<u64> {
    if n > 8 {
        return None;
    }
    let s = b.get(o..o + n)?;
    Some(s.iter().fold(0u64, |a, &x| (a << 8) | x as u64))
}

/// Iterates child boxes in `b`: yields (type, payload_start, payload_end) relative to `b`.
pub(crate) fn boxes(b: &[u8]) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= b.len() {
        let size = be32(b, i).unwrap() as u64;
        let typ: [u8; 4] = b[i + 4..i + 8].try_into().unwrap();
        let (hdr, size) = match size {
            1 => match ben(b, i + 8, 8) {
                Some(s) => (16usize, s),
                None => break,
            },
            0 => (8, (b.len() - i) as u64),
            s => (8, s),
        };
        if size < hdr as u64 || i as u64 + size > b.len() as u64 {
            break;
        }
        out.push((typ, i + hdr, i + size as usize));
        i += size as usize;
    }
    out
}

/// Property by 1-based index (0 means "none" in HEIF).
fn prop(meta: &Meta, k: u16) -> Option<&Vec<u8>> {
    meta.props.get((k as usize).checked_sub(1)?).filter(|p| p.len() >= 8)
}

struct Extent {
    offset: u64,
    length: u64,
}

struct Meta {
    primary: u32,
    /// (item_id, item_type)
    items: Vec<(u32, [u8; 4])>,
    /// (ref_type, from, to)
    refs: Vec<([u8; 4], u32, u32)>,
    /// raw property boxes (with header), 1-based index = position + 1
    props: Vec<Vec<u8>>,
    /// item -> property indices
    assoc: Vec<(u32, Vec<u16>)>,
    /// item -> (construction_method, extents)
    locs: Vec<(u32, u8, Vec<Extent>)>,
    idat: Vec<u8>,
}

fn parse_meta(m: &[u8]) -> Option<Meta> {
    // `m` is the meta payload *including* its FullBox version/flags.
    let mut meta = Meta {
        primary: 0,
        items: vec![],
        refs: vec![],
        props: vec![],
        assoc: vec![],
        locs: vec![],
        idat: vec![],
    };
    // Counted over every iloc box: a file may (wrongly) have many.
    let mut extents = 0usize;
    for (t, s, e) in boxes(m.get(4..)?) {
        let (s, e) = (s + 4, e + 4);
        let b = &m[s..e];
        match &t {
            b"pitm" => meta.primary = if byte(b, 0)? == 0 { be16(b, 4)? } else { be32(b, 4)? },
            b"iinf" => {
                let start = if byte(b, 0)? == 0 { 6 } else { 8 };
                for (it, is, ie) in boxes(b.get(start..)?) {
                    if &it != b"infe" {
                        continue;
                    }
                    let x = &b[start + is..start + ie];
                    let Some(v) = byte(x, 0) else { continue };
                    if v >= 2 {
                        let (id, o) = if v == 2 { (be16(x, 4)?, 6) } else { (be32(x, 4)?, 8) };
                        let typ: [u8; 4] = x.get(o + 2..o + 6)?.try_into().ok()?;
                        meta.items.push((id, typ));
                    }
                }
            }
            b"iref" => {
                let wide = byte(b, 0)? != 0;
                for (rt, rs, re) in boxes(b.get(4..)?) {
                    let x = &b[4 + rs..4 + re];
                    let (from, mut o) = if wide { (be32(x, 0)?, 4) } else { (be16(x, 0)?, 2) };
                    let n = be16(x, o)?;
                    o += 2;
                    for _ in 0..n {
                        let to = if wide { be32(x, o)? } else { be16(x, o)? };
                        o += if wide { 4 } else { 2 };
                        meta.refs.push((rt, from, to));
                    }
                }
            }
            b"iprp" => {
                for (pt, ps, pe) in boxes(b) {
                    let x = &b[ps..pe];
                    match &pt {
                        b"ipco" => {
                            // keep full boxes (header included) so they can be copied verbatim
                            let base = ps;
                            let mut i = 0;
                            for (_, _, ce) in boxes(x) {
                                meta.props.push(b[base + i..base + ce].to_vec());
                                i = ce;
                            }
                        }
                        b"ipma" => {
                            let v = byte(x, 0)?;
                            let flags = be32(x, 0)? & 0xFF_FFFF;
                            let n = be32(x, 4)?;
                            let mut o = 8;
                            for _ in 0..n {
                                let id = if v < 1 { be16(x, o)? } else { be32(x, o)? };
                                o += if v < 1 { 2 } else { 4 };
                                let cnt = *x.get(o)?;
                                o += 1;
                                let mut idx = Vec::new();
                                for _ in 0..cnt {
                                    if flags & 1 != 0 {
                                        idx.push((be16(x, o)? & 0x7FFF) as u16);
                                        o += 2;
                                    } else {
                                        idx.push((*x.get(o)? & 0x7F) as u16);
                                        o += 1;
                                    }
                                }
                                meta.assoc.push((id, idx));
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"iloc" => {
                let v = byte(b, 0)?;
                let (b4, b5) = (byte(b, 4)?, byte(b, 5)?);
                let off_size = (b4 >> 4) as usize;
                let len_size = (b4 & 0xF) as usize;
                let base_size = (b5 >> 4) as usize;
                let idx_size = if v == 1 || v == 2 { (b5 & 0xF) as usize } else { 0 };
                let (n, mut o) = if v < 2 { (be16(b, 6)?, 8) } else { (be32(b, 6)?, 10) };
                for _ in 0..n {
                    let id = if v < 2 { be16(b, o)? } else { be32(b, o)? };
                    o += if v < 2 { 2 } else { 4 };
                    let mut method = 0u8;
                    if v == 1 || v == 2 {
                        method = (be16(b, o)? & 0xF) as u8;
                        o += 2;
                    }
                    o += 2; // data_reference_index
                    let base = ben(b, o, base_size)?;
                    o += base_size;
                    let ec = be16(b, o)?;
                    o += 2;
                    extents += ec as usize;
                    if extents > MAX_EXTENTS {
                        return None;
                    }
                    let mut ext = Vec::new();
                    for _ in 0..ec {
                        o += idx_size;
                        let eo = ben(b, o, off_size)?;
                        o += off_size;
                        let el = ben(b, o, len_size)?;
                        o += len_size;
                        ext.push(Extent { offset: base.checked_add(eo)?, length: el });
                    }
                    meta.locs.push((id, method, ext));
                }
            }
            b"idat" => meta.idat = b.to_vec(),
            _ => {}
        }
    }
    Some(meta)
}

/// Finds and parses the top-level `meta` box, reading through `read(offset, len)`.
fn top_meta<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(read: &mut F) -> io::Result<Option<Meta>> {
    let mut pos = 0u64;
    let mut meta_range = None;
    for _ in 0..8 {
        let h = read(pos, 16)?;
        if h.len() < 8 {
            break;
        }
        let mut size = be32(&h, 0).unwrap() as u64;
        let mut hdr = 8;
        if size == 1 {
            size = ben(&h, 8, 8).unwrap_or(0);
            hdr = 16;
        }
        if size < hdr {
            break;
        }
        if &h[4..8] == b"meta" {
            if size > MAX_META {
                return Ok(None);
            }
            meta_range = Some((pos + hdr, size - hdr));
            break;
        }
        let Some(next) = pos.checked_add(size) else { break };
        pos = next;
    }
    let Some((mstart, mlen)) = meta_range else { return Ok(None) };
    let mbytes = read(mstart, mlen as usize)?;
    Ok(parse_meta(&mbytes))
}

/// Largest `Exif` item read for the capture time. Real ones are 2–60 KB (with a
/// small embedded preview at most); the dates sit in the first few hundred bytes.
const MAX_EXIF_ITEM: u64 = 256 * 1024;

/// The `Exif` item: its bytes and where the TIFF header starts in them.
/// `Ok(Some(None))`: a HEIF file without one; `Ok(None)`: not a HEIF file we can read.
#[allow(clippy::type_complexity)]
pub fn exif_item<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(read: &mut F) -> io::Result<Option<Option<(Vec<u8>, usize)>>> {
    let Some(meta) = top_meta(read)? else { return Ok(None) };
    let Some(&(id, _)) = meta.items.iter().find(|(_, t)| t == b"Exif") else { return Ok(Some(None)) };
    let Some((_, method, extents)) = meta.locs.iter().find(|(i, _, _)| *i == id) else { return Ok(Some(None)) };
    let mut data = Vec::new();
    for e in extents {
        let want = e.length.min(MAX_EXIF_ITEM.saturating_sub(data.len() as u64));
        if want == 0 {
            break;
        }
        match method {
            0 => data.extend_from_slice(&read(e.offset, want as usize)?),
            1 => data.extend_from_slice(
                meta.idat.get(e.offset as usize..e.offset.saturating_add(want).min(meta.idat.len() as u64) as usize).unwrap_or_default(),
            ),
            _ => return Ok(Some(None)),
        }
    }
    // The item starts with a 4-byte offset to the TIFF header (usually 6: after "Exif\0\0").
    let start = be32(&data, 0).map_or(usize::MAX, |skip| 4usize.saturating_add(skip as usize));
    Ok(Some((start < data.len()).then_some((data, start))))
}

/// Capture time from the `Exif` item (normalised like `crate::taken::exif`).
/// `Ok(Some(""))`: the file was understood and has no date; `Ok(None)`: not a HEIF
/// file we can read. In iPhone files the item sits right after `meta`, in blocks
/// the thumbnail read has usually fetched already.
pub fn exif_taken<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(read: &mut F) -> io::Result<Option<String>> {
    Ok(exif_item(read)?.map(|x| x.and_then(|(data, start)| crate::thumb::tiff_taken(&data, start)).unwrap_or_default()))
}

/// Reads the HEIC thumbnail item and returns it as a small, self-contained HEIC file.
/// `Ok(None)` if the file has no usable thumbnail.
pub fn extract_thumbnail_heic(src: &mut Source) -> io::Result<Option<Vec<u8>>> {
    Ok(thumbnail_parts(src)?.map(|(props, data)| build_heic(&props, &data)))
}

/// Like `extract_thumbnail_heic`, but the small file has no rotation/mirror: they are
/// returned separately for the caller to apply. Used on Windows, so the result does
/// not depend on whether the installed HEIF decoder applies them.
pub fn extract_thumbnail_plain(src: &mut Source) -> io::Result<Option<(Vec<u8>, Vec<Transform>)>> {
    Ok(thumbnail_parts(src)?.map(|(props, data)| {
        let (rest, transforms) = split_transforms(props);
        (build_heic(&rest, &data), transforms)
    }))
}

/// The thumbnail item's properties (with the primary's rotation/mirror if it has none)
/// and its coded bytes.
fn thumbnail_parts(src: &mut Source) -> io::Result<Option<(Vec<Vec<u8>>, Vec<u8>)>> {
    let Some(meta) = top_meta(&mut |o, l| src.read_range(o, l))? else { return Ok(None) };

    // Thumbnail = item with a 'thmb' reference to the primary item, coded as a single HEVC image.
    let mut cands: Vec<u32> = meta
        .refs
        .iter()
        .filter(|(t, _, to)| t == b"thmb" && *to == meta.primary)
        .map(|(_, from, _)| *from)
        .filter(|id| meta.items.iter().any(|(i, t)| i == id && t == b"hvc1"))
        .collect();
    cands.dedup();
    // Prefer the largest one (by ispe) if several.
    let dims = |id: u32| -> u32 {
        meta.assoc
            .iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, idx)| {
                idx.iter().find_map(|&k| {
                    let p = prop(&meta, k)?;
                    (p.get(4..8)? == b"ispe").then(|| be32(p, 12).unwrap_or(0).max(be32(p, 16).unwrap_or(0)))
                })
            })
            .unwrap_or(0)
    };
    cands.sort_by_key(|&id| std::cmp::Reverse(dims(id)));
    let Some(&thumb) = cands.first() else { return Ok(None) };

    let Some((_, method, extents)) = meta.locs.iter().find(|(i, _, _)| *i == thumb) else { return Ok(None) };
    let mut data = Vec::new();
    for e in extents {
        // A thumbnail is tens of KB; anything big means a broken or unusual file.
        if e.length == 0 || data.len() as u64 + e.length > MAX_THUMB_ITEM || e.offset.checked_add(e.length).is_none() {
            return Ok(None);
        }
        match method {
            0 => data.extend_from_slice(&src.read_range(e.offset, e.length as usize)?),
            1 => data.extend_from_slice(
                meta.idat
                    .get(e.offset as usize..e.offset.saturating_add(e.length) as usize)
                    .unwrap_or_default(),
            ),
            _ => return Ok(None),
        }
    }
    if data.is_empty() {
        return Ok(None);
    }

    // Properties of the thumbnail. If it has no rotation/mirror of its own, inherit the primary's
    // (encoders write orientation on both, but be safe).
    let Some(mut props) = props_of(&meta, thumb) else { return Ok(None) };
    let has = |ps: &Vec<Vec<u8>>, t: &[u8]| ps.iter().any(|p| p.get(4..8) == Some(t));
    if !has(&props, b"irot") && !has(&props, b"imir") {
        let Some(primary) = props_of(&meta, meta.primary) else { return Ok(None) };
        for p in primary {
            if matches!(p.get(4..8), Some(b"irot") | Some(b"imir")) {
                props.push(p);
            }
        }
    }
    // Our tiny file indexes properties with 7 bits; real thumbnails have a handful.
    if !has(&props, b"hvcC") || props.len() > 127 {
        return Ok(None);
    }
    Ok(Some((props, data)))
}

/// Orientation steps of a HEIF image, in the order they apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    /// `irot`: quarter turns counter-clockwise (0–3).
    Rotate(u8),
    /// `imir`: 1 flips left-right, 0 top-bottom (how ImageIO reads Apple's files;
    /// see `video::frame_as_heic`).
    Mirror(u8),
}

fn transform_of(p: &[u8]) -> Option<Transform> {
    match p.get(4..8)? {
        b"irot" => Some(Transform::Rotate(p.get(8)? & 3)),
        b"imir" => Some(Transform::Mirror(p.get(8)? & 1)),
        _ => None,
    }
}

/// Separates rotation/mirror properties from the rest. The transforms keep their order.
pub fn split_transforms(props: Vec<Vec<u8>>) -> (Vec<Vec<u8>>, Vec<Transform>) {
    let mut rest = Vec::new();
    let mut transforms = Vec::new();
    for p in props {
        match transform_of(&p) {
            Some(t) => transforms.push(t),
            None => rest.push(p),
        }
    }
    (rest, transforms)
}

/// Parses the top-level `meta` of a whole HEIF file held in memory.
fn meta_in_memory(file: &[u8]) -> Option<Meta> {
    let (_, s, e) = boxes(file).into_iter().find(|(t, _, _)| t == b"meta")?;
    // Same limit as when the meta is read from the file.
    if (e - s) as u64 > MAX_META {
        return None;
    }
    parse_meta(&file[s..e])
}

/// Rotation/mirror of the primary image of a whole HEIF file in memory.
pub fn primary_transforms(file: &[u8]) -> Vec<Transform> {
    let Some(meta) = meta_in_memory(file) else { return Vec::new() };
    props_of(&meta, meta.primary).unwrap_or_default().iter().filter_map(|p| transform_of(p)).collect()
}

/// The property box for one transform.
pub(crate) fn transform_box(t: Transform) -> Vec<u8> {
    let mut b = Vec::new();
    match t {
        Transform::Rotate(q) => put_box(&mut b, b"irot", &[q & 3]),
        Transform::Mirror(m) => put_box(&mut b, b"imir", &[m & 1]),
    }
    b
}

/// Rebuilds a single-image HEIC (in memory) with the given rotation/mirror instead of
/// its own. With `[Rotate(1)]` (a quarter turn counter-clockwise) this is how the app
/// finds out once whether the OS decoder applies `irot`/`imir` itself (the result is
/// taller than wide) or not.
pub fn with_transforms(file: &[u8], transforms: &[Transform]) -> Option<Vec<u8>> {
    let meta = meta_in_memory(file)?;
    if !meta.items.iter().any(|(i, t)| *i == meta.primary && t == b"hvc1") {
        return None;
    }
    let (_, method, extents) = meta.locs.iter().find(|(i, _, _)| *i == meta.primary)?;
    let mut data = Vec::new();
    for e in extents {
        let (s, l) = (usize::try_from(e.offset).ok()?, usize::try_from(e.length).ok()?);
        let src = if *method == 1 { &meta.idat } else if *method == 0 { file } else { return None };
        data.extend_from_slice(src.get(s..s.checked_add(l)?)?);
    }
    let (mut props, _) = split_transforms(props_of(&meta, meta.primary)?);
    props.extend(transforms.iter().map(|&t| transform_box(t)));
    (props.len() <= 127).then(|| build_heic(&props, &data))
}

/// Copies of an item's property boxes, in order. `None` if there are more than our
/// small file can index (127) or they add up to more than `MAX_ITEM_PROPS` bytes:
/// checked before copying anything.
fn props_of(meta: &Meta, id: u32) -> Option<Vec<Vec<u8>>> {
    let Some((_, idx)) = meta.assoc.iter().find(|(i, _)| *i == id) else { return Some(Vec::new()) };
    if idx.len() > 127 {
        return None;
    }
    let mut bytes = 0usize;
    for &k in idx {
        bytes += prop(meta, k).map_or(0, |p| p.len());
        if bytes > MAX_ITEM_PROPS {
            return None;
        }
    }
    Some(idx.iter().filter_map(|&k| prop(meta, k).cloned()).collect())
}

pub(crate) fn put_box(out: &mut Vec<u8>, typ: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(typ);
    out.extend_from_slice(body);
}

/// Builds a minimal single-image HEIC file.
pub(crate) fn build_heic(props: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
    build_heif(b"hvc1", props, data)
}

/// Builds a minimal single-image HEIF file whose image item is coded as `item_type`
/// (`hvc1` = HEVC, `avc1` = H.264).
pub(crate) fn build_heif(item_type: &[u8; 4], props: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
    let mut ftyp = Vec::new();
    if item_type == b"avc1" {
        put_box(&mut ftyp, b"ftyp", b"avci\0\0\0\0mif1avci");
    } else {
        put_box(&mut ftyp, b"ftyp", b"heic\0\0\0\0mif1heic");
    }

    let build_meta = |mdat_data_offset: u32| -> Vec<u8> {
        let mut m = vec![0, 0, 0, 0]; // FullBox v0
        let mut hb = vec![0, 0, 0, 0, 0, 0, 0, 0];
        hb.extend_from_slice(b"pict");
        hb.extend_from_slice(&[0u8; 12]);
        hb.push(0);
        put_box(&mut m, b"hdlr", &hb);
        put_box(&mut m, b"pitm", &[0, 0, 0, 0, 0, 1]);
        let mut infe = vec![2, 0, 0, 0, 0, 1, 0, 0];
        infe.extend_from_slice(item_type);
        infe.push(0);
        let mut iinf = vec![0, 0, 0, 0, 0, 1];
        put_box(&mut iinf, b"infe", &infe);
        put_box(&mut m, b"iinf", &iinf);
        let mut ipco = Vec::new();
        for p in props {
            ipco.extend_from_slice(p);
        }
        let mut ipma = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 1, props.len() as u8];
        for (i, p) in props.iter().enumerate() {
            let essential = matches!(p.get(4..8), Some(b"hvcC" | b"avcC" | b"irot" | b"imir"));
            ipma.push(((i + 1) as u8) | if essential { 0x80 } else { 0 });
        }
        let mut iprp = Vec::new();
        put_box(&mut iprp, b"ipco", &ipco);
        put_box(&mut iprp, b"ipma", &ipma);
        put_box(&mut m, b"iprp", &iprp);
        let mut iloc = vec![0, 0, 0, 0, 0x44, 0x00, 0, 1, 0, 1, 0, 0, 0, 1];
        iloc.extend_from_slice(&mdat_data_offset.to_be_bytes());
        iloc.extend_from_slice(&(data.len() as u32).to_be_bytes());
        put_box(&mut m, b"iloc", &iloc);
        let mut out = Vec::new();
        put_box(&mut out, b"meta", &m);
        out
    };
    // Meta size does not depend on the offset value, so build twice.
    let meta_len = build_meta(0).len();
    let offset = (ftyp.len() + meta_len + 8) as u32;
    let mut out = ftyp;
    out.extend_from_slice(&build_meta(offset));
    put_box(&mut out, b"mdat", data);
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    /// A HEIC-shaped file: primary item 1, thumbnail item 2 (`thmb` -> 1) whose data is `thumb`.
    pub(crate) fn sample_heic(thumb: &[u8]) -> Vec<u8> {
        sample_heic_with(thumb, &[])
    }

    /// Like `sample_heic`, with extra properties (e.g. irot/imir) on the thumbnail.
    pub(crate) fn sample_heic_with(thumb: &[u8], extra: &[Transform]) -> Vec<u8> {
        let mut ftyp = Vec::new();
        put_box(&mut ftyp, b"ftyp", b"heic\0\0\0\0mif1heic");
        let build = |data_off: u32| {
            let mut m = vec![0, 0, 0, 0];
            let mut hb = vec![0u8; 8];
            hb.extend_from_slice(b"pict");
            hb.extend_from_slice(&[0u8; 13]);
            put_box(&mut m, b"hdlr", &hb);
            put_box(&mut m, b"pitm", &[0, 0, 0, 0, 0, 1]);
            let mut iinf = vec![0, 0, 0, 0, 0, 2];
            for id in [1u8, 2] {
                let mut infe = vec![2, 0, 0, 0, 0, id, 0, 0];
                infe.extend_from_slice(b"hvc1");
                infe.push(0);
                put_box(&mut iinf, b"infe", &infe);
            }
            put_box(&mut m, b"iinf", &iinf);
            let mut iref = vec![0, 0, 0, 0];
            put_box(&mut iref, b"thmb", &[0, 2, 0, 1, 0, 1]);
            put_box(&mut m, b"iref", &iref);
            let mut ipco = Vec::new();
            put_box(&mut ipco, b"hvcC", &[1, 2, 3, 4]);
            put_box(&mut ipco, b"ispe", &[0, 0, 0, 0, 0, 0, 1, 64, 0, 0, 0, 240]);
            for &t in extra {
                ipco.extend_from_slice(&transform_box(t));
            }
            let mut ipma = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 2 + extra.len() as u8, 0x81, 0x02];
            ipma.extend((0..extra.len()).map(|i| 0x83 + i as u8));
            let mut iprp = Vec::new();
            put_box(&mut iprp, b"ipco", &ipco);
            put_box(&mut iprp, b"ipma", &ipma);
            put_box(&mut m, b"iprp", &iprp);
            let mut iloc = vec![0, 0, 0, 0, 0x44, 0x00, 0, 1, 0, 2, 0, 0, 0, 1];
            iloc.extend_from_slice(&data_off.to_be_bytes());
            iloc.extend_from_slice(&(thumb.len() as u32).to_be_bytes());
            put_box(&mut m, b"iloc", &iloc);
            let mut out = Vec::new();
            put_box(&mut out, b"meta", &m);
            out
        };
        let off = (ftyp.len() + build(0).len() + 8) as u32;
        let mut out = ftyp;
        out.extend_from_slice(&build(off));
        put_box(&mut out, b"mdat", thumb);
        out
    }

    fn with_source<T>(bytes: &[u8], name: &str, f: impl FnOnce(&mut Source) -> T) -> T {
        let p = std::env::temp_dir().join(format!("pv-heif-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        let mut src = Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap();
        let r = f(&mut src);
        drop(src);
        std::fs::remove_file(&p).ok();
        r
    }

    fn extract(bytes: &[u8], name: &str) -> io::Result<Option<Vec<u8>>> {
        with_source(bytes, name, extract_thumbnail_heic)
    }

    /// Single-image HEVC HEIC, 64×32: red / blue on top, green / yellow below.
    pub(crate) const PROBE: &[u8] = include_bytes!("../assets/probe.heic");

    fn has_box(file: &[u8], t: &[u8; 4]) -> bool {
        file.windows(4).any(|w| w == t)
    }

    #[test]
    fn plain_thumbnail_leaves_orientation_to_the_caller() {
        use Transform::*;
        let file = sample_heic_with(b"THUMBDATA", &[Mirror(1), Rotate(3)]);
        // macOS: the small file keeps irot/imir for ImageIO.
        let small = extract(&file, "keep").unwrap().unwrap();
        assert!(has_box(&small, b"irot") && has_box(&small, b"imir"));
        // Windows: taken out, returned in their order.
        let (plain, t) = with_source(&file, "plain", extract_thumbnail_plain).unwrap().unwrap();
        assert_eq!(t, vec![Mirror(1), Rotate(3)]);
        assert!(!has_box(&plain, b"irot") && !has_box(&plain, b"imir"));
        assert!(plain.ends_with(b"THUMBDATA") && has_box(&plain, b"hvcC"));
        // No orientation at all: nothing to apply.
        let (_, t) = with_source(&sample_heic(b"X"), "none", extract_thumbnail_plain).unwrap().unwrap();
        assert!(t.is_empty());
    }

    #[test]
    fn transforms_of_whole_files() {
        use Transform::*;
        assert!(primary_transforms(PROBE).iter().all(|t| *t == Rotate(0)));
        let turned = with_transforms(PROBE, &[Rotate(1)]).unwrap();
        assert_eq!(primary_transforms(&turned), vec![Rotate(1)]);
        let both = with_transforms(PROBE, &[Mirror(0), Rotate(2)]).unwrap();
        assert_eq!(primary_transforms(&both), vec![Mirror(0), Rotate(2)]);
        // Same coded image, same config.
        assert!(has_box(&turned, b"hvcC") && has_box(&turned, b"ispe"));
        assert!(primary_transforms(b"not a heif").is_empty());
        assert!(with_transforms(b"not a heif", &[]).is_none());
        for cut in 0..PROBE.len() {
            let _ = with_transforms(&PROBE[..cut], &[Rotate(1)]);
            let _ = primary_transforms(&PROBE[..cut]);
        }
        // A meta box over `MAX_META` is not parsed, as when reading from the file.
        let padded = |pad: usize| {
            let (_, ms, me) = boxes(&turned).into_iter().find(|(t, _, _)| t == b"meta").unwrap();
            let mut body = turned[ms..me].to_vec();
            put_box(&mut body, b"free", &vec![0u8; pad]);
            let mut f = turned[..ms - 8].to_vec();
            put_box(&mut f, b"meta", &body);
            f.extend_from_slice(&turned[me..]);
            f
        };
        assert_eq!(primary_transforms(&padded(1024)), vec![Rotate(1)]);
        assert!(primary_transforms(&padded(MAX_META as usize)).is_empty());
    }

    #[test]
    fn split_keeps_order() {
        use Transform::*;
        let props = vec![transform_box(Rotate(1)), b"\0\0\0\x0chvcC1234".to_vec(), transform_box(Mirror(0))];
        let (rest, t) = split_transforms(props);
        assert_eq!(t, vec![Rotate(1), Mirror(0)]);
        assert_eq!(rest.len(), 1);
    }

    /// A broken `iloc` claiming 65535 empty extents per item must not allocate much.
    /// (A 1,252-byte file of these used to take about 220 MB.)
    #[test]
    fn huge_extent_counts_are_refused() {
        let items = 200u16;
        let mut iloc = vec![0, 0, 0, 0, 0x00, 0x00];
        iloc.extend_from_slice(&items.to_be_bytes());
        for id in 0..items {
            iloc.extend_from_slice(&id.to_be_bytes());
            iloc.extend_from_slice(&[0, 0, 0xFF, 0xFF]); // data_reference_index, 65535 extents
        }
        let mut m = vec![0, 0, 0, 0];
        put_box(&mut m, b"iloc", &iloc);
        assert!(parse_meta(&m).is_none());
        // Counted over the whole file: many small iloc boxes add up too.
        let mut m = vec![0, 0, 0, 0];
        for _ in 0..3 {
            let mut iloc = vec![0, 0, 0, 0, 0x00, 0x00, 0, 1, 0, 1, 0, 0];
            iloc.extend_from_slice(&2000u16.to_be_bytes());
            put_box(&mut m, b"iloc", &iloc);
        }
        assert!(parse_meta(&m).is_none());
        // A normal number of extents is still fine.
        let mut ok = vec![0, 0, 0, 0, 0x44, 0x00, 0, 1, 0, 1, 0, 0, 0, 1];
        ok.extend_from_slice(&[0, 0, 0, 10, 0, 0, 0, 5]);
        let mut m = vec![0, 0, 0, 0];
        put_box(&mut m, b"iloc", &ok);
        assert_eq!(parse_meta(&m).unwrap().locs.len(), 1);
    }

    /// `ipma` pointing at one big property 255 times must not copy it 255 times.
    #[test]
    fn big_repeated_properties_are_not_copied() {
        let big = {
            let mut b = Vec::new();
            put_box(&mut b, b"colr", &vec![7u8; 600 * 1024]);
            b
        };
        let mut meta = parse_meta(&{
            let mut m = vec![0, 0, 0, 0];
            put_box(&mut m, b"pitm", &[0, 0, 0, 0, 0, 1]);
            m
        })
        .unwrap();
        meta.props = vec![big.clone()];
        meta.assoc = vec![(1, vec![1; 255]), (2, vec![1]), (3, vec![1; 128])];
        assert!(props_of(&meta, 1).is_none(), "255 × 600 KB refused");
        assert_eq!(props_of(&meta, 2).unwrap(), vec![big]);
        assert!(props_of(&meta, 3).is_none(), "more than 127 properties");
        assert_eq!(props_of(&meta, 9).unwrap().len(), 0);
    }

    #[test]
    fn finds_thumbnail_item() {
        let file = sample_heic(b"THUMBDATA");
        let small = extract(&file, "ok").unwrap().expect("thumbnail");
        // The rebuilt file carries exactly the thumbnail bytes in its mdat.
        assert!(small.ends_with(b"THUMBDATA"));
        assert!(small.windows(4).any(|w| w == b"hvcC"));
    }

    /// A HEIF file with a primary image (item 1) and an `Exif` item (item 3) whose
    /// bytes are `exif`, stored in `mdat` (method 0) or in `idat` (method 1).
    pub(crate) fn heif_with_exif(exif: &[u8], in_idat: bool) -> Vec<u8> {
        let mut ftyp = Vec::new();
        put_box(&mut ftyp, b"ftyp", b"heic\0\0\0\0mif1heic");
        let build = |off: u32| {
            let mut m = vec![0, 0, 0, 0];
            put_box(&mut m, b"pitm", &[0, 0, 0, 0, 0, 1]);
            let mut iinf = vec![0, 0, 0, 0, 0, 2];
            for (id, t) in [(1u8, b"hvc1"), (3, b"Exif")] {
                let mut infe = vec![2, 0, 0, 0, 0, id, 0, 0];
                infe.extend_from_slice(t);
                infe.push(0);
                put_box(&mut iinf, b"infe", &infe);
            }
            put_box(&mut m, b"iinf", &iinf);
            // iloc v1 (has construction methods), 4-byte offsets and lengths.
            let mut iloc = vec![1, 0, 0, 0, 0x44, 0x00, 0, 1, 0, 3, 0, if in_idat { 1 } else { 0 }, 0, 0, 0, 1];
            iloc.extend_from_slice(&(if in_idat { 0 } else { off }).to_be_bytes());
            iloc.extend_from_slice(&(exif.len() as u32).to_be_bytes());
            put_box(&mut m, b"iloc", &iloc);
            if in_idat {
                put_box(&mut m, b"idat", exif);
            }
            let mut out = Vec::new();
            put_box(&mut out, b"meta", &m);
            out
        };
        let off = (ftyp.len() + build(0).len() + 8) as u32;
        let mut out = ftyp;
        out.extend_from_slice(&build(off));
        put_box(&mut out, b"mdat", if in_idat { b"" } else { exif });
        out
    }

    fn exif_item(date: Option<&str>) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]));
        let jpeg = crate::thumb::tests::exif_jpeg(&img, 1, date, None);
        let len = be16(&jpeg, 4).unwrap() as usize;
        let mut item = 6u32.to_be_bytes().to_vec();
        item.extend_from_slice(b"Exif\0\0");
        item.extend_from_slice(&jpeg[12..4 + len]);
        item
    }

    #[test]
    fn capture_time_from_the_exif_item() {
        let read_in = |file: &[u8]| {
            let mut read = |o: u64, l: usize| -> io::Result<Vec<u8>> {
                let s = (o as usize).min(file.len());
                Ok(file[s..s.saturating_add(l).min(file.len())].to_vec())
            };
            exif_taken(&mut read).unwrap()
        };
        for in_idat in [false, true] {
            let f = heif_with_exif(&exif_item(Some("2024:08:01 12:34:56")), in_idat);
            assert_eq!(read_in(&f).as_deref(), Some("2024-08-01 12:34:56"), "idat {in_idat}");
            assert_eq!(crate::thumb::taken_in_memory(&f, crate::listing::Kind::Heic).as_deref(), Some("2024-08-01 12:34:56"));
            let f = heif_with_exif(&exif_item(None), in_idat);
            assert_eq!(read_in(&f).as_deref(), Some(""));
        }
        // No Exif item at all: understood, nothing recorded. Not HEIF: unknown.
        assert_eq!(read_in(&sample_heic(b"T")).as_deref(), Some(""));
        assert_eq!(read_in(b"not a heif file"), None);
        // Broken items never panic.
        let good = heif_with_exif(&exif_item(Some("2024:08:01 12:34:56")), false);
        for cut in 0..good.len() {
            let _ = read_in(&good[..cut]);
            let mut bad = good.clone();
            bad[cut] ^= 0xA5;
            let _ = read_in(&bad);
        }
    }

    /// Truncated or scribbled-over files must never panic (that used to kill a worker thread).
    #[test]
    fn broken_files_do_not_panic() {
        let good = sample_heic(b"THUMBDATA-THUMBDATA");
        for cut in 0..good.len() {
            let _ = extract(&good[..cut], "cut");
        }
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..3000 {
            let mut f = good.clone();
            for _ in 0..1 + rnd() % 4 {
                let i = (rnd() % f.len() as u64) as usize;
                f[i] = match rnd() % 4 {
                    0 => 0,
                    1 => 0xFF,
                    2 => 1,
                    _ => rnd() as u8,
                };
            }
            let _ = extract(&f, "fuzz");
        }
    }
}
