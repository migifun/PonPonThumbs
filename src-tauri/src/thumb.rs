//! Thumbnail generation.
//!
//! Two phases, so that slow files never hold up fast ones:
//!
//! * `fast` — reads only the beginning of the file and uses the small preview the
//!   camera/phone already embedded (JPEG: EXIF thumbnail, HEIC: thumbnail item).
//!   Typically ~20–60 KB per photo.
//! * `full` — reads the whole file and decodes it (scaled down while decoding where
//!   possible). Used only when `fast` finds nothing.

use crate::listing::Kind;
use crate::reader::Source;
use image::{imageops, RgbImage};
use std::io;

/// Longest side of stored thumbnails.
pub const MAX_SIZE: u32 = 256;
/// Embedded previews smaller than this are not good enough; decode the full image instead.
const MIN_EMBEDDED: u32 = 120;
/// First read for JPEGs. Covers the EXIF thumbnail of most cameras in one round trip.
pub static HEAD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(32 * 1024);

pub struct Thumb {
    pub jpeg: Vec<u8>,
    pub w: u32,
    pub h: u32,
    pub method: &'static str,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The file cannot be made into a thumbnail (broken, too big, ...): remembered.
    Decode(String),
    /// This computer could not decode it right now (a codec missing or failing):
    /// not remembered, so it is tried again after the codec is installed or works.
    Unavailable(String),
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Decode(s) => write!(f, "decode: {s}"),
            Error::Unavailable(s) => write!(f, "decoder unavailable: {s}"),
        }
    }
}

/// Can this platform make thumbnails for this kind at all?
/// Decided *before* reading anything, so unsupported files cost no network traffic.
pub fn supported(kind: Kind) -> bool {
    match kind {
        // HEIC needs the OS's HEVC decoder: ImageIO on macOS; on Windows WIC with
        // Microsoft's HEIF + HEVC extensions, checked once (`wic::probe`).
        #[cfg(windows)]
        Kind::Heic => crate::wic::heic_supported(),
        #[cfg(not(windows))]
        Kind::Heic => cfg!(target_os = "macos"),
        // Videos: the duration everywhere; the frame needs the OS decoder (macOS for now).
        Kind::Jpeg | Kind::Other | Kind::Video => true,
    }
}

/// Why a file will not get a thumbnail, known from its kind and size alone.
/// `size` may be unknown yet (names-only listing); the worker checks again once
/// the file is open.
pub fn skip_reason(kind: Kind, size: Option<u64>) -> Option<&'static str> {
    if !supported(kind) {
        if kind == Kind::Heic && cfg!(windows) {
            return Some("needs the HEIF and HEVC extensions from Microsoft");
        }
        return Some("unsupported on this platform");
    }
    // Files without a cheap path would have to be read whole.
    if !has_fast_path(kind) && size.is_some_and(|s| s > crate::reader::MAX_FULL_READ) {
        return Some("too large");
    }
    None
}

/// Does this kind have a cheap "read only the start" path?
pub fn has_fast_path(kind: Kind) -> bool {
    match kind {
        Kind::Jpeg => true,
        Kind::Heic => cfg!(any(target_os = "macos", windows)),
        Kind::Other => false,
        // Never read whole: index + one key frame.
        Kind::Video => true,
    }
}

/// Phase 1. `Ok(None)` means "no usable embedded preview; needs the full read".
pub fn fast(src: &mut Source, kind: Kind) -> Result<Option<Thumb>, Error> {
    match kind {
        Kind::Video => Err(Error::Decode("videos go through thumb::video".into())),
        Kind::Jpeg => jpeg_exif_thumb(src),
        #[cfg(target_os = "macos")]
        Kind::Heic => {
            let Some(small) = crate::heif::extract_thumbnail_heic(src)? else { return Ok(None) };
            match crate::imageio::decode_thumbnail(&small, MAX_SIZE) {
                Ok(img) if img.width().max(img.height()) >= MIN_EMBEDDED => Ok(Some(finish(img, "heic-thumb"))),
                Ok(_) => Ok(None),
                Err(e) => {
                    log::debug!("HEIC thumbnail item not decodable: {e}");
                    Ok(None)
                }
            }
        }
        // Orientation is taken out of the small file and applied here, so the result
        // does not depend on whether the installed decoder applies it.
        #[cfg(windows)]
        Kind::Heic => {
            heic_decoder()?;
            let Some((small, transforms)) = crate::heif::extract_thumbnail_plain(src)? else { return Ok(None) };
            match crate::wic::decode(&small, MAX_SIZE, MAX_HEIC_PIXELS) {
                Ok(img) if img.width().max(img.height()) >= MIN_EMBEDDED => {
                    Ok(Some(finish(apply_transforms(img, &transforms), "heic-thumb-wic")))
                }
                Ok(_) => Ok(None),
                // A broken thumbnail item: try the whole picture.
                Err(e) if e.is_bad_data() => {
                    log::debug!("HEIC thumbnail item not decodable: {e}");
                    Ok(None)
                }
                // The decoder failed: reading the whole file would not help.
                Err(e) => Err(Error::Unavailable(e.to_string())),
            }
        }
        _ => Ok(None),
    }
}

/// Windows: HEIC thumbnails need the check (`wic::wait`) to have found a working
/// decoder. Otherwise the file is left alone and not remembered as broken.
#[cfg(windows)]
fn heic_decoder() -> Result<&'static crate::wic::Probe, Error> {
    match crate::wic::wait() {
        Some(p) if p.support == crate::wic::HeicSupport::Ok => Ok(p),
        Some(p) => Err(Error::Unavailable(format!("HEIC: {:?} ({})", p.support, p.detail))),
        None => Err(Error::Unavailable("HEIC: the check did not finish in time".into())),
    }
}

/// Largest HEIC decoded whole on Windows (the decoder holds the full picture).
#[cfg(windows)]
const MAX_HEIC_PIXELS: u64 = 100_000_000;

/// Can a job of this kind run now? Windows: HEIC jobs wait (without holding a
/// worker) until the HEIC check has finished; everything else runs at once.
pub fn ready(kind: Kind) -> bool {
    #[cfg(windows)]
    if kind == Kind::Heic {
        return crate::wic::settled();
    }
    let _ = kind;
    true
}

/// What is left to do after a decoder that applied only some of a file's steps
/// (rotations if `rotated`, mirrors if `mirrored`): undo what it did, then do all
/// of them. (A mirror before a quarter turn is not the same mirror after it, so
/// the missing steps alone would be wrong.)
pub fn remaining_steps(
    file: &[crate::heif::Transform],
    rotated: bool,
    mirrored: bool,
) -> Vec<crate::heif::Transform> {
    use crate::heif::Transform::{Mirror, Rotate};
    if !rotated && !mirrored {
        return file.to_vec();
    }
    let done = file.iter().filter(|t| match t {
        Rotate(_) => rotated,
        Mirror(_) => mirrored,
    });
    let undo = done.rev().map(|t| match *t {
        Rotate(q) => Rotate((4 - q % 4) % 4),
        Mirror(m) => Mirror(m),
    });
    let mut steps: Vec<_> = undo.collect();
    steps.extend_from_slice(file);
    steps
}

/// Applies HEIF rotation/mirror steps in order.
pub fn apply_transforms(mut img: RgbImage, transforms: &[crate::heif::Transform]) -> RgbImage {
    use crate::heif::Transform;
    for t in transforms {
        img = match *t {
            // irot turns counter-clockwise; imageops::rotate90 is clockwise.
            Transform::Rotate(1) => imageops::rotate270(&img),
            Transform::Rotate(2) => imageops::rotate180(&img),
            Transform::Rotate(3) => imageops::rotate90(&img),
            Transform::Rotate(_) => img,
            Transform::Mirror(1) => imageops::flip_horizontal(&img),
            Transform::Mirror(_) => imageops::flip_vertical(&img),
        };
    }
    img
}

/// What this build can do for video frames. Stored with each video result; a video
/// stored "without a frame" by an older/less capable version (lower number, or no
/// number) is tried again. Negative numbers: `Codec::missing_code`.
pub const VIDEO_FRAME_VERSION: i64 = if cfg!(any(target_os = "macos", windows)) { 1 } else { 0 };

/// What is stored with a video besides its frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoMeta {
    /// Duration in ms; `None` when the index doesn't say (e.g. fragmented MP4).
    pub dur: Option<u64>,
    /// `VIDEO_FRAME_VERSION`, or the code of the codec whose decoder was missing.
    pub fver: i64,
}

/// Negative frame-version codes (see `Codec::missing_code`) whose decoder is
/// installed now: videos stored with one of them are tried again.
pub fn installed_codec_codes() -> Vec<i64> {
    #[cfg(windows)]
    {
        use crate::video::Codec;
        [Codec::H264, Codec::Hevc].into_iter().filter(|&c| crate::mf::has_decoder(c)).map(Codec::missing_code).collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// Video: duration (ms) and, where the OS can decode it, a thumbnail of the first
/// key frame. Reads only the index and that one frame (≈0.2–0.35 MB measured on
/// iPhone/Android clips of 3–100 s, 5–190 MB; at most ≈12.5 MB: `video::MAX_MOOV` + `MAX_FRAME`). `Err(Decode)` = not a video we understand.
pub fn video(src: &mut Source) -> Result<(Option<Thumb>, VideoMeta), Error> {
    let info = crate::video::probe(src)?.ok_or_else(|| Error::Decode("no video index".into()))?;
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut meta = VideoMeta { dur: (info.duration_ms > 0).then_some(info.duration_ms), fver: VIDEO_FRAME_VERSION };
    #[cfg(target_os = "macos")]
    {
        let Some(frame) = crate::video::read_keyframe(src, &info)? else { return Ok((None, meta)) };
        let Some(still) = crate::video::frame_as_heic(&info, &frame) else { return Ok((None, meta)) };
        match crate::imageio::decode_thumbnail(&still, MAX_SIZE) {
            Ok(img) => Ok((Some(finish(img, "video-frame")), meta)),
            Err(e) => {
                log::debug!("video frame not decodable: {e}");
                Ok((None, meta))
            }
        }
    }
    #[cfg(windows)]
    {
        let Some(codec) = crate::video::codec_of(&info) else { return Ok((None, meta)) };
        // No decoder: don't even read the frame. Remembered by codec, so the video is
        // tried again once one is installed (e.g. "HEVC Video Extensions").
        if !crate::mf::has_decoder(codec) {
            meta.fver = codec.missing_code();
            return Ok((None, meta));
        }
        let Some(frame) = crate::video::read_keyframe(src, &info)? else { return Ok((None, meta)) };
        let Some((codec, stream)) = crate::video::annexb(&info, &frame) else { return Ok((None, meta)) };
        match crate::mf::decode_frame(&info, codec, &stream) {
            Ok(img) => {
                let img = apply_transforms(img, &crate::video::frame_transforms(&info));
                Ok((Some(finish(img, "video-frame")), meta))
            }
            Err(crate::mf::Error::Missing(c)) => {
                meta.fver = c.missing_code();
                Ok((None, meta))
            }
            // This computer's trouble (start-up, settings, memory): like a missing
            // HEIC decoder, not remembered, so the video is tried again next time.
            Err(e @ crate::mf::Error::Env(_)) => Err(Error::Unavailable(format!("video frame: {e}"))),
            Err(e @ crate::mf::Error::Bad(_)) => {
                log::info!("video frame not decodable: {e}");
                Ok((None, meta))
            }
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    Ok((None, meta))
}

/// Phase 2: read everything and decode.
pub fn full(src: &mut Source, kind: Kind) -> Result<Thumb, Error> {
    if kind == Kind::Video {
        return Err(Error::Decode("videos are never read whole".into()));
    }
    #[cfg(windows)]
    let heic = if kind == Kind::Heic { Some(heic_decoder()?) } else { None };
    let data = match src.read_all() {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => return Err(Error::Decode(e.to_string())),
        Err(e) => return Err(e.into()),
    };
    // PNG/TIFF/… are decoded at full resolution (up to DECODE_LIMIT each); cap how many
    // run at once so the total stays bounded too.
    let _permit = (kind == Kind::Other || (cfg!(windows) && kind == Kind::Heic)).then(DecodePermit::acquire);
    #[cfg(target_os = "macos")]
    {
        match crate::imageio::decode_thumbnail(&data, MAX_SIZE) {
            Ok(img) => return Ok(finish(img, "imageio")),
            Err(e) if kind == Kind::Heic => return Err(Error::Decode(e)),
            Err(e) => log::debug!("ImageIO failed ({e}); trying Rust decoders"),
        }
    }
    #[cfg(windows)]
    if let Some(p) = heic {
        let img = crate::wic::decode(&data, MAX_SIZE, MAX_HEIC_PIXELS).map_err(|e| {
            if e.is_bad_data() {
                Error::Decode(e.to_string())
            } else {
                Error::Unavailable(e.to_string())
            }
        })?;
        let steps = remaining_steps(&crate::heif::primary_transforms(&data), p.applies_rotation, p.applies_mirror);
        return Ok(finish(apply_transforms(img, &steps), "wic"));
    }
    match kind {
        Kind::Jpeg => jpeg_scaled(&data).map(|i| finish(i, "jpeg-scaled")),
        Kind::Heic => Err(Error::Decode("HEIC is not supported on this platform yet".into())),
        Kind::Other => generic(&data).map(|i| finish(i, "generic")),
        Kind::Video => unreachable!("checked above"),
    }
}

fn finish(img: RgbImage, method: &'static str) -> Thumb {
    let img = fit(img, MAX_SIZE);
    let (w, h) = img.dimensions();
    let mut jpeg = Vec::with_capacity(16 * 1024);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82);
    enc.encode_image(&img).expect("encoding to memory cannot fail");
    Thumb { jpeg, w, h, method }
}

fn fit(img: RgbImage, max: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    if w <= max && h <= max {
        return img;
    }
    let (nw, nh) = if w >= h {
        (max, ((h as u64 * max as u64) / w as u64).max(1) as u32)
    } else {
        (((w as u64 * max as u64) / h as u64).max(1) as u32, max)
    };
    // Area-averaging downscale: sharp and fast.
    imageops::thumbnail(&img, nw, nh)
}

// ---------------------------------------------------------------- JPEG / EXIF

struct ExifInfo {
    orientation: u32,
    /// Main image size according to EXIF (before rotation), if recorded.
    main_dims: Option<(u32, u32)>,
    /// (offset, length) of the embedded thumbnail, relative to file start.
    thumb: Option<(u64, usize)>,
}

/// Walks JPEG markers up to the first scan and parses the EXIF APP1 segment.
/// `read(off, len)` returns bytes at an absolute file offset. Only the IFD entries we
/// need are fetched — not the whole (often 40 KB+, MakerNote-heavy) APP1 segment.
fn read_exif<F>(mut read: F) -> io::Result<Option<ExifInfo>>
where
    F: FnMut(u64, usize) -> io::Result<Vec<u8>>,
{
    let soi = read(0, 2)?;
    if soi != [0xFF, 0xD8] {
        return Ok(None);
    }
    let mut pos: u64 = 2;
    for _ in 0..64 {
        let hdr = read(pos, 4)?;
        if hdr.len() < 4 || hdr[0] != 0xFF {
            return Ok(None);
        }
        let marker = hdr[1];
        if marker == 0xFF {
            pos += 1; // fill byte
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            return Ok(None); // reached image data without EXIF
        }
        let seg_len = u16::from_be_bytes([hdr[2], hdr[3]]) as u64;
        if seg_len < 2 {
            return Ok(None);
        }
        if marker == 0xE1 && seg_len > 8 {
            let ident = read(pos + 4, 6)?;
            if ident == b"Exif\0\0" {
                let tiff_start = pos + 10;
                let tiff_len = seg_len - 8;
                return parse_tiff(&mut read, tiff_start, tiff_len);
            }
        }
        pos += 2 + seg_len;
    }
    Ok(None)
}

/// Minimal TIFF/EXIF walker: IFD0 (orientation, EXIF sub-IFD pointer), the EXIF IFD
/// (pixel dimensions) and IFD1 (thumbnail offset/length).
fn parse_tiff<F>(read: &mut F, base: u64, len: u64) -> io::Result<Option<ExifInfo>>
where
    F: FnMut(u64, usize) -> io::Result<Vec<u8>>,
{
    let h = read(base, 8)?;
    if h.len() < 8 {
        return Ok(None);
    }
    let le = match &h[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(None),
    };
    let u16_ = |b: &[u8], o: usize| -> u32 {
        let x = [b[o], b[o + 1]];
        (if le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) }) as u32
    };
    let u32_ = |b: &[u8], o: usize| -> u32 {
        let x = [b[o], b[o + 1], b[o + 2], b[o + 3]];
        if le { u32::from_le_bytes(x) } else { u32::from_be_bytes(x) }
    };
    // Returns (tag -> value) for SHORT/LONG entries, and the next-IFD offset.
    let mut read_ifd = |off: u32| -> io::Result<Option<(Vec<(u32, u32)>, u32)>> {
        if off < 8 || off as u64 + 2 > len {
            return Ok(None);
        }
        let c = read(base + off as u64, 2)?;
        if c.len() < 2 {
            return Ok(None);
        }
        let n = u16_(&c, 0) as usize;
        if n == 0 || n > 512 {
            return Ok(None);
        }
        let body = read(base + off as u64 + 2, n * 12 + 4)?;
        if body.len() < n * 12 + 4 {
            return Ok(None);
        }
        let mut tags = Vec::with_capacity(n);
        for k in 0..n {
            let e = &body[k * 12..k * 12 + 12];
            let (tag, typ, count) = (u16_(e, 0), u16_(e, 2), u32_(e, 4));
            if count != 1 {
                continue;
            }
            let val = match typ {
                3 => u16_(e, 8), // SHORT
                4 => u32_(e, 8), // LONG
                _ => continue,
            };
            tags.push((tag, val));
        }
        Ok(Some((tags, u32_(&body, n * 12))))
    };
    let get = |t: &Vec<(u32, u32)>, tag: u32| t.iter().find(|x| x.0 == tag).map(|x| x.1);

    let Some((ifd0, next)) = read_ifd(u32_(&h, 4))? else { return Ok(None) };
    let orientation = get(&ifd0, 0x0112).unwrap_or(1);
    let mut main_dims = None;
    if let Some(exif_off) = get(&ifd0, 0x8769) {
        if let Some((exif, _)) = read_ifd(exif_off)? {
            if let (Some(w), Some(h)) = (get(&exif, 0xA002), get(&exif, 0xA003)) {
                if w > 0 && h > 0 {
                    main_dims = Some((w, h));
                }
            }
        }
    }
    let mut thumb = None;
    if next != 0 {
        if let Some((ifd1, _)) = read_ifd(next)? {
            if let (Some(o), Some(l)) = (get(&ifd1, 0x0201), get(&ifd1, 0x0202)) {
                if l > 0 && o as u64 + l as u64 <= len {
                    thumb = Some((base + o as u64, l as usize));
                }
            }
        }
    }
    Ok(Some(ExifInfo { orientation, main_dims, thumb }))
}

fn jpeg_exif_thumb(src: &mut Source) -> Result<Option<Thumb>, Error> {
    // Prime the block cache with one read of the head; EXIF almost always lives there.
    src.read_range(0, HEAD.load(std::sync::atomic::Ordering::Relaxed))?;
    let Some(info) = read_exif(|off, len| src.read_range(off, len))? else {
        return Ok(None);
    };
    let Some((off, len)) = info.thumb else { return Ok(None) };
    let bytes = src.read_range(off, len)?;
    let Ok(img) = decode_jpeg(&bytes, None) else { return Ok(None) };
    if img.width().max(img.height()) < MIN_EMBEDDED {
        return Ok(None);
    }
    let img = crop_letterbox(img, info.main_dims);
    let img = orient(img, info.orientation);
    Ok(Some(finish(img, "exif")))
}

/// Many cameras store a 4:3 (160x120) preview even for 3:2 or 16:9 photos, padded
/// with black bars. Cut the bars off using the real image's aspect ratio.
fn crop_letterbox(img: RgbImage, main: Option<(u32, u32)>) -> RgbImage {
    let Some((mw, mh)) = main else { return img };
    let (w, h) = img.dimensions();
    let main_ar = mw as f64 / mh as f64;
    let ar = w as f64 / h as f64;
    if (main_ar - ar).abs() / ar < 0.03 {
        return img;
    }
    let (cw, ch) = if main_ar > ar {
        (w, ((w as f64 / main_ar).round() as u32).clamp(1, h))
    } else {
        (((h as f64 * main_ar).round() as u32).clamp(1, w), h)
    };
    imageops::crop_imm(&img, (w - cw) / 2, (h - ch) / 2, cw, ch).to_image()
}

fn orient(img: RgbImage, o: u32) -> RgbImage {
    match o {
        2 => imageops::flip_horizontal(&img),
        3 => imageops::rotate180(&img),
        4 => imageops::flip_vertical(&img),
        5 => imageops::flip_horizontal(&imageops::rotate90(&img)),
        6 => imageops::rotate90(&img),
        7 => imageops::flip_horizontal(&imageops::rotate270(&img)),
        8 => imageops::rotate270(&img),
        _ => img,
    }
}

/// Decodes a JPEG, optionally letting the decoder shrink by up to 8x (DCT scaling).
fn decode_jpeg(data: &[u8], scale_to: Option<u16>) -> Result<RgbImage, Error> {
    use jpeg_decoder::{Decoder, PixelFormat};
    let mut dec = Decoder::new(data);
    dec.set_max_decoding_buffer_size(256 * 1024 * 1024);
    if let Some(s) = scale_to {
        dec.scale(s, s).map_err(|e| Error::Decode(e.to_string()))?;
    }
    let px = dec.decode().map_err(|e| Error::Decode(e.to_string()))?;
    let info = dec.info().ok_or_else(|| Error::Decode("no info".into()))?;
    let (w, h) = (info.width as u32, info.height as u32);
    let rgb: Vec<u8> = match info.pixel_format {
        PixelFormat::RGB24 => px,
        PixelFormat::L8 => px.iter().flat_map(|&l| [l, l, l]).collect(),
        PixelFormat::L16 => px.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0]]).collect(),
        PixelFormat::CMYK32 => px
            .chunks_exact(4)
            .flat_map(|c| {
                // Adobe CMYK JPEGs are stored inverted.
                let k = c[3] as u32;
                [(c[0] as u32 * k / 255) as u8, (c[1] as u32 * k / 255) as u8, (c[2] as u32 * k / 255) as u8]
            })
            .collect(),
    };
    RgbImage::from_raw(w, h, rgb).ok_or_else(|| Error::Decode("bad buffer".into()))
}

fn jpeg_scaled(data: &[u8]) -> Result<RgbImage, Error> {
    let orientation = read_exif(|off, len| {
        let s = (off as usize).min(data.len());
        let e = (s + len).min(data.len());
        Ok(data[s..e].to_vec())
    })
    .ok()
    .flatten()
    .map(|i| i.orientation)
    .unwrap_or(1);
    let img = decode_jpeg(data, Some(MAX_SIZE as u16))?;
    Ok(orient(fit(img, MAX_SIZE), orientation))
}

/// Per-image allocation cap for full-resolution decodes.
const DECODE_LIMIT: u64 = 512 * 1024 * 1024;
/// How many full-resolution decodes may run at once (so at most ~1 GB in total).
const DECODE_SLOTS: usize = 2;

/// Counting semaphore for full-resolution decodes.
pub struct DecodePermit;
static DECODES: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());

impl DecodePermit {
    pub fn acquire() -> Self {
        let mut n = DECODES.0.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= DECODE_SLOTS {
            n = DECODES.1.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
        DecodePermit
    }
}
impl Drop for DecodePermit {
    // Also runs when a decoder panics, so a slot is never lost.
    fn drop(&mut self) {
        *DECODES.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        DECODES.1.notify_one();
    }
}

fn generic(data: &[u8]) -> Result<RgbImage, Error> {
    // Cap the decoded size: a 30000x30000 PNG would otherwise need gigabytes.
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(DECODE_LIMIT);
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(30_000);
    let mut reader = image::ImageReader::new(io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| Error::Decode(e.to_string()))?;
    reader.limits(limits);
    let img = reader.decode().map_err(|e| Error::Decode(e.to_string()))?;
    let img = img.thumbnail(MAX_SIZE, MAX_SIZE);
    // Put transparent images on white.
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = RgbImage::new(w, h);
    for (o, p) in out.pixels_mut().zip(rgba.pixels()) {
        let a = p[3] as u32;
        for c in 0..3 {
            o[c] = ((p[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// No more than DECODE_SLOTS full-resolution decodes at once, and a panicking
    /// decode gives its slot back.
    #[test]
    fn decode_slots_are_bounded_and_released() {
        let peak = Arc::new(AtomicUsize::new(0));
        let now = Arc::new(AtomicUsize::new(0));
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let (peak, now) = (peak.clone(), now.clone());
                std::thread::spawn(move || {
                    let _ = std::panic::catch_unwind(move || {
                        let _p = DecodePermit::acquire();
                        let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(n, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        now.fetch_sub(1, Ordering::SeqCst);
                        if i % 3 == 0 {
                            panic!("decoder blew up");
                        }
                    });
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= DECODE_SLOTS);
        // Every slot came back (including from the panicking ones): all can be taken again.
        // (Other tests may briefly hold one, so wait rather than check a counter.)
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let all: Vec<_> = (0..DECODE_SLOTS).map(|_| DecodePermit::acquire()).collect();
            tx.send(all.len()).unwrap();
        });
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), DECODE_SLOTS);
    }

    // ---------------------------------------------------------- HEIF orientation

    use crate::heif::Transform::{self, Mirror, Rotate};

    /// Which of the probe's four colours a pixel is: r(ed), b(lue), g(reen), y(ellow).
    fn colour(p: &image::Rgb<u8>) -> char {
        let [r, g, b] = p.0.map(|c| c as i32);
        let refs = [('r', [230, 40, 40]), ('b', [40, 60, 230]), ('g', [40, 190, 60]), ('y', [240, 220, 40])];
        refs.iter().min_by_key(|(_, c)| (r - c[0]).pow(2) + (g - c[1]).pow(2) + (b - c[2]).pow(2)).unwrap().0
    }

    /// Colours of the four quadrant centres: top-left, top-right, bottom-left, bottom-right.
    fn quadrants(img: &RgbImage) -> String {
        let (w, h) = img.dimensions();
        [(w / 4, h / 4), (3 * w / 4, h / 4), (w / 4, 3 * h / 4), (3 * w / 4, 3 * h / 4)]
            .iter()
            .map(|&(x, y)| colour(img.get_pixel(x, y)))
            .collect()
    }

    fn quad_image() -> RgbImage {
        RgbImage::from_fn(64, 32, |x, y| {
            image::Rgb(match (x < 32, y < 16) {
                (true, true) => [230, 40, 40],
                (false, true) => [40, 60, 230],
                (true, false) => [40, 190, 60],
                (false, false) => [240, 220, 40],
            })
        })
    }

    const CASES: &[&[Transform]] = &[
        &[],
        &[Rotate(1)],
        &[Rotate(2)],
        &[Rotate(3)],
        &[Mirror(0)],
        &[Mirror(1)],
        &[Mirror(1), Rotate(1)],
        &[Mirror(0), Rotate(3)],
    ];

    #[test]
    fn transforms_turn_and_flip() {
        let img = quad_image();
        assert_eq!(quadrants(&img), "rbgy");
        let got: Vec<(String, (u32, u32))> = CASES
            .iter()
            .map(|t| {
                let o = apply_transforms(img.clone(), t);
                (quadrants(&o), o.dimensions())
            })
            .collect();
        let want = [
            ("rbgy", (64, 32)),
            ("byrg", (32, 64)), // a quarter counter-clockwise: the right side goes up
            ("ygbr", (64, 32)),
            ("gryb", (32, 64)),
            ("gyrb", (64, 32)), // imir 0: top-bottom
            ("bryg", (64, 32)), // imir 1: left-right
            ("rgby", (32, 64)),
            ("rgby", (32, 64)),
        ];
        for (i, ((q, d), w)) in got.iter().zip(want).enumerate() {
            assert_eq!((q.as_str(), *d), w, "case {:?}", CASES[i]);
        }
    }

    /// A decoder that applied only some steps, fixed up by `remaining_steps`, ends
    /// where all steps applied would.
    #[test]
    fn remaining_steps_finish_the_job() {
        let img = quad_image();
        for t in CASES {
            let want = apply_transforms(img.clone(), t);
            for (rot, mir) in [(false, false), (true, false), (false, true), (true, true)] {
                let applied: Vec<_> = t
                    .iter()
                    .copied()
                    .filter(|s| matches!((s, rot, mir), (Rotate(_), true, _) | (Mirror(_), _, true)))
                    .collect();
                let by_decoder = apply_transforms(img.clone(), &applied);
                let ours = apply_transforms(by_decoder, &remaining_steps(t, rot, mir));
                assert_eq!(ours, want, "case {t:?}, decoder applied rotation {rot} mirror {mir}");
            }
        }
        // Applied everything: nothing left; applied nothing: everything left.
        let t = [Mirror(1), Rotate(1)];
        assert_eq!(apply_transforms(quad_image(), &remaining_steps(&t, true, true)), quad_image());
        assert_eq!(remaining_steps(&t, false, false), t.to_vec());
    }

    /// The same, with ImageIO's picture as the reference (macOS): a decoder that
    /// turns but does not flip, then our fix-up, equals ImageIO with both.
    #[cfg(target_os = "macos")]
    #[test]
    fn remaining_steps_match_imageio() {
        let plain = crate::imageio::decode_thumbnail(crate::heif::tests::PROBE, 256).unwrap();
        for t in CASES {
            let file = crate::heif::with_transforms(crate::heif::tests::PROBE, t).unwrap();
            let os = crate::imageio::decode_thumbnail(&file, 256).unwrap();
            let rotated_only: Vec<_> = t.iter().copied().filter(|s| matches!(s, Rotate(_))).collect();
            let ours = apply_transforms(apply_transforms(plain.clone(), &rotated_only), &remaining_steps(t, true, false));
            assert_eq!((quadrants(&ours), ours.dimensions()), (quadrants(&os), os.dimensions()), "case {t:?}");
        }
    }

    /// The reference: what ImageIO (macOS) shows for the same file with irot/imir.
    /// Windows applies the steps itself with `apply_transforms`; both must agree.
    #[cfg(target_os = "macos")]
    #[test]
    fn transforms_match_imageio() {
        let plain = crate::imageio::decode_thumbnail(crate::heif::tests::PROBE, 256).unwrap();
        assert_eq!(plain.dimensions(), (64, 32));
        assert_eq!(quadrants(&plain), "rbgy");
        for t in CASES {
            let file = crate::heif::with_transforms(crate::heif::tests::PROBE, t).unwrap();
            let os = crate::imageio::decode_thumbnail(&file, 256).unwrap();
            let ours = apply_transforms(plain.clone(), t);
            assert_eq!((quadrants(&ours), ours.dimensions()), (quadrants(&os), os.dimensions()), "case {t:?}");
        }
    }

    /// The real clips end to end: index, key frame, decoder, orientation. On macOS
    /// (ImageIO) every clip gives its frame; on Windows a clip whose decoder is
    /// missing must say which one (so it is tried again once it is installed).
    #[test]
    fn video_clips_give_upright_frames() {
        use std::sync::{atomic::AtomicBool, Arc};
        for (name, want, size, missing) in [
            ("clip-h264.mp4", "rbgy", (64, 32), -1),
            ("clip-hevc.mp4", "rbgy", (64, 32), -2),
            // 10-bit HEVC (Main 10, like iPhone HDR clips).
            ("clip-hevc10.mp4", "rbgy", (64, 32), -2),
            // Shown turned a quarter clockwise (rotation 270 = a quarter counter-
            // clockwise in HEIF terms): the right side goes up.
            ("clip-h264-rot.mp4", "byrg", (32, 64), -1),
        ] {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/test").join(name);
            let mut src = Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap();
            let (thumb, meta) = video(&mut src).unwrap();
            println!("{name}: frame {}, {meta:?}", thumb.is_some());
            match thumb {
                Some(t) => {
                    let img = image::load_from_memory(&t.jpeg).unwrap().to_rgb8();
                    assert_eq!((img.dimensions(), quadrants(&img).as_str()), (size, want), "{name}");
                    assert_eq!(meta.fver, VIDEO_FRAME_VERSION);
                }
                None => {
                    assert!(cfg!(not(target_os = "macos")), "{name}: macOS decodes every clip");
                    if cfg!(windows) {
                        assert_eq!(meta.fver, missing, "{name}: no frame, so its decoder must be missing");
                    }
                }
            }
        }
    }
}
