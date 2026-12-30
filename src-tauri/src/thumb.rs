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
    /// When the photo was taken, from the file's own record (see `crate::taken`):
    /// `None` = not looked for, `Some("")` = looked, none recorded.
    pub taken: Option<String>,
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
        Kind::Jpeg | Kind::Other | Kind::Video | Kind::Raw => true,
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
        // The small picture embedded in it.
        Kind::Raw => true,
    }
}

/// Phase 1. `Ok(None)` means "no usable embedded preview; needs the full read".
pub fn fast(src: &mut Source, kind: Kind) -> Result<Option<Thumb>, Error> {
    match kind {
        Kind::Video => Err(Error::Decode("videos go through thumb::video".into())),
        Kind::Jpeg => jpeg_exif_thumb(src),
        Kind::Raw => raw_thumb(src),
        #[cfg(target_os = "macos")]
        Kind::Heic => {
            let Some(small) = crate::heif::extract_thumbnail_heic(src)? else { return Ok(None) };
            match crate::imageio::decode_thumbnail(&small, MAX_SIZE) {
                Ok(img) if img.width().max(img.height()) >= MIN_EMBEDDED => {
                    Ok(Some(Thumb { taken: heic_taken(src), ..finish(img, "heic-thumb") }))
                }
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
                    Ok(Some(Thumb { taken: heic_taken(src), ..finish(apply_transforms(img, &transforms), "heic-thumb-wic") }))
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

/// Capture time of a HEIC file whose thumbnail was just read (meta is in the block cache).
#[cfg(any(target_os = "macos", windows))]
fn heic_taken(src: &mut Source) -> Option<String> {
    Some(crate::heif::exif_taken(&mut |o, l| src.read_range(o, l)).ok().flatten().unwrap_or_default())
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
/// 2: Motion JPEG, and on the Mac every codec the system decodes (`vt.rs`).
pub const VIDEO_FRAME_VERSION: i64 = if cfg!(any(target_os = "macos", windows)) { 2 } else { 0 };

/// What is stored with a video besides its frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoMeta {
    /// Duration in ms; `None` when the index doesn't say (e.g. fragmented MP4).
    pub dur: Option<u64>,
    /// `VIDEO_FRAME_VERSION`, or the code of the codec whose decoder was missing.
    pub fver: i64,
    /// When it was recorded (see `crate::taken`): "" = not recorded.
    pub taken: Option<String>,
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
/// iPhone/Android clips of 3–100 s, 5–190 MB; at most ≈20 MB: `video::MAX_MOOV` + `MAX_FRAME`). `Err(Decode)` = not a video we understand.
pub fn video(src: &mut Source) -> Result<(Option<Thumb>, VideoMeta), Error> {
    let info = crate::video::probe(src)?.ok_or_else(|| Error::Decode("no video index".into()))?;
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut meta = VideoMeta {
        dur: (info.duration_ms > 0).then_some(info.duration_ms),
        fver: VIDEO_FRAME_VERSION,
        taken: Some(info.taken.clone().unwrap_or_default()),
    };
    #[cfg(target_os = "macos")]
    {
        let Some(frame) = crate::video::read_keyframe(src, &info)? else { return Ok((None, meta)) };
        match mac_frame(&info, &frame, MAX_SIZE, false) {
            Ok(img) => Ok((Some(finish(img, "video-frame")), meta)),
            Err(e) => {
                log::debug!("video frame not decodable: {e}");
                Ok((None, meta))
            }
        }
    }
    #[cfg(windows)]
    {
        if crate::video::is_motion_jpeg(&info) {
            let Some(frame) = crate::video::read_keyframe(src, &info)? else { return Ok((None, meta)) };
            return Ok((motion_jpeg(&info, &frame, MAX_SIZE).map(|i| finish(i, "video-frame")), meta));
        }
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
    if kind == Kind::Raw {
        let (img, taken) = raw_picture(src, MAX_SIZE, false)?;
        return Ok(Thumb { taken: Some(taken), ..finish(img, "raw") });
    }
    #[cfg(windows)]
    let heic = if kind == Kind::Heic { Some(heic_decoder()?) } else { None };
    let data = match src.read_all() {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => return Err(Error::Decode(e.to_string())),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    let t = full_decode(&data, kind, heic);
    #[cfg(not(windows))]
    let t = full_decode(&data, kind);
    // The whole file is in memory: its capture time costs nothing more.
    t.map(|t| Thumb { taken: Some(taken_in_memory(&data, kind).unwrap_or_default()), ..t })
}

/// Longest side of a picture for viewing. Bigger requests are cut to this: a 4K
/// screen at most, and ≈50 MB of pixels while it is made.
pub const VIEW_MAX: u32 = 4096;

/// A picture for viewing (preview / large view): the whole file decoded, upright,
/// with its longest side at most `max` (never enlarged). Reads the file once; a
/// cancelled `src` stops the read. Videos: their first frame, like the thumbnail.
pub fn view(src: &mut Source, kind: Kind, max: u32) -> Result<RgbImage, Error> {
    let max = max.clamp(64, VIEW_MAX);
    if let Some(why) = skip_reason(kind, Some(src.size)) {
        return Err(if supported(kind) { Error::Decode(why.into()) } else { Error::Unavailable(why.into()) });
    }
    if kind == Kind::Video {
        return view_video(src, max);
    }
    if kind == Kind::Raw {
        return raw_picture(src, max, true).map(|r| r.0);
    }
    #[cfg(windows)]
    let heic = if kind == Kind::Heic { Some(heic_decoder()?) } else { None };
    let data = match src.read_all() {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => return Err(Error::Decode(e.to_string())),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    let r = decode_scaled(&data, kind, max, true, heic);
    #[cfg(not(windows))]
    let r = decode_scaled(&data, kind, max, true);
    r.map(|(img, _)| img)
}

/// Motion JPEG (many older digital cameras): the frame is a JPEG picture.
/// `None`: another codec, or not decodable that way.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn motion_jpeg(info: &crate::video::VideoInfo, frame: &[u8], max: u32) -> Option<RgbImage> {
    if !crate::video::is_motion_jpeg(info) {
        return None;
    }
    let mut img = jpeg_scaled(frame, max).ok()?;
    // Interlaced (Motion JPEG-A of old capture devices): the frame is two pictures of
    // half the height, every other line each. The first one, at its full height.
    let flat = (img.width() as f64 / img.height() as f64) / (info.width as f64 / info.height.max(1) as f64);
    if (1.8..2.2).contains(&flat) {
        img = image::imageops::resize(&img, img.width(), img.height() * 2, image::imageops::FilterType::Triangle);
    }
    Some(apply_transforms(fit(img, max), &crate::video::frame_transforms(info)))
}

/// A key frame, upright, at most `max` pixels. H.264 / HEVC as a still by ImageIO;
/// what that does not take (MPEG-4 of older cameras, Motion JPEG, ProRes, DV...) by
/// the system's video decoders.
#[cfg(target_os = "macos")]
fn mac_frame(info: &crate::video::VideoInfo, frame: &[u8], max: u32, large: bool) -> Result<RgbImage, String> {
    if let Some(still) = crate::video::frame_as_heic(info, frame) {
        match crate::imageio::decode_image(&still, max, large) {
            Ok(img) => return Ok(img),
            Err(e) => log::debug!("not as a still: {e}"),
        }
    }
    if let Some(img) = motion_jpeg(info, frame, max) {
        return Ok(img);
    }
    let _permit = DecodePermit::acquire(); // (a whole frame in memory, like PNG)
    let img = crate::vt::decode_frame(&info.entry, frame)?;
    Ok(apply_transforms(fit(img, max), &crate::video::frame_transforms(info)))
}

/// First key frame of a video at up to `max` pixels (only the index and that frame are read).
fn view_video(src: &mut Source, max: u32) -> Result<RgbImage, Error> {
    let info = crate::video::probe(src)?.ok_or_else(|| Error::Decode("no video index".into()))?;
    let frame = crate::video::read_keyframe(src, &info)?.ok_or_else(|| Error::Decode("no key frame".into()))?;
    #[cfg(target_os = "macos")]
    {
        mac_frame(&info, &frame, max, true).map_err(Error::Decode)
    }
    #[cfg(windows)]
    {
        if let Some(img) = motion_jpeg(&info, &frame, max) {
            return Ok(img);
        }
        let (codec, stream) = crate::video::annexb(&info, &frame).ok_or_else(|| Error::Decode("frame".into()))?;
        let img = crate::mf::decode_frame(&info, codec, &stream).map_err(|e| Error::Unavailable(e.to_string()))?;
        Ok(fit(apply_transforms(img, &crate::video::frame_transforms(&info)), max))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (frame, max);
        Err(Error::Unavailable("no video decoder here".into()))
    }
}

/// JPEG for a viewed picture.
pub fn encode_view(img: &RgbImage) -> Vec<u8> {
    let mut jpeg = Vec::with_capacity(img.width() as usize * img.height() as usize / 4);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
    enc.encode_image(img).expect("encoding to memory cannot fail");
    jpeg
}

/// Capture time only, for files whose thumbnail was made before dates were kept.
/// Reads just the bytes that hold it (EXIF block, HEIF `meta` + `Exif` item, video
/// index): usually one or two 16 KB blocks. "" = the file records none.
pub fn taken_only(src: &mut Source, kind: Kind) -> io::Result<String> {
    if kind == Kind::Raw {
        return Ok(raw_info(src)?.and_then(|i| i.taken).unwrap_or_default());
    }
    let mut read = |o: u64, l: usize| src.read_range(o, l);
    Ok(match kind {
        Kind::Raw => None,
        Kind::Jpeg => read_exif(&mut read)?.and_then(|i| i.taken),
        Kind::Heic => crate::heif::exif_taken(&mut read)?,
        Kind::Video => return Ok(crate::video::probe(src)?.and_then(|i| i.taken).unwrap_or_default()),
        Kind::Other => {
            let h = read(0, 4)?;
            if h.starts_with(b"II*\0") || h.starts_with(b"MM\0*") {
                parse_tiff(&mut read, 0, u32::MAX as u64)?.and_then(|i| i.taken)
            } else {
                None
            }
        }
    }
    .unwrap_or_default())
}

/// Capture time recorded in a whole file held in memory (JPEG / TIFF EXIF, HEIC `Exif` item).
pub fn taken_in_memory(data: &[u8], kind: Kind) -> Option<String> {
    let read = |off: u64, len: usize| -> io::Result<Vec<u8>> {
        let s = (off as usize).min(data.len());
        Ok(data[s..s.saturating_add(len).min(data.len())].to_vec())
    };
    match kind {
        Kind::Jpeg => read_exif(read).ok().flatten()?.taken,
        Kind::Heic => crate::heif::exif_taken(&mut { read }).ok().flatten(),
        // TIFF carries EXIF itself.
        Kind::Other if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") => tiff_taken(data, 0),
        _ => None,
    }
}

/// Capture time of a TIFF/EXIF block starting at `start` in `data`.
pub(crate) fn tiff_taken(data: &[u8], start: usize) -> Option<String> {
    let mut read = |off: u64, len: usize| -> io::Result<Vec<u8>> {
        let s = (off as usize).min(data.len());
        Ok(data[s..s.saturating_add(len).min(data.len())].to_vec())
    };
    let len = data.len().checked_sub(start)? as u64;
    parse_tiff(&mut read, start as u64, len).ok().flatten()?.taken
}

fn full_decode(data: &[u8], kind: Kind, #[cfg(windows)] heic: Option<&'static crate::wic::Probe>) -> Result<Thumb, Error> {
    #[cfg(windows)]
    let r = decode_scaled(data, kind, MAX_SIZE, false, heic);
    #[cfg(not(windows))]
    let r = decode_scaled(data, kind, MAX_SIZE, false);
    r.map(|(img, method)| finish(img, method))
}

/// Decodes a whole file held in memory into an upright picture whose longest side
/// is at most `max` (decoders shrink while decoding where they can). `large`: the
/// picture is for viewing, so an embedded small preview must not be used instead.
pub fn decode_scaled(
    data: &[u8],
    kind: Kind,
    max: u32,
    large: bool,
    #[cfg(windows)] heic: Option<&'static crate::wic::Probe>,
) -> Result<(RgbImage, &'static str), Error> {
    let _ = large;
    // PNG/TIFF/… are decoded at full resolution (up to DECODE_LIMIT each); cap how many
    // run at once so the total stays bounded too.
    let _permit = (matches!(kind, Kind::Other | Kind::Raw) || (cfg!(windows) && kind == Kind::Heic)).then(DecodePermit::acquire);
    #[cfg(target_os = "macos")]
    {
        match crate::imageio::decode_image(data, max, large) {
            Ok(img) => return Ok((img, "imageio")),
            Err(e) if matches!(kind, Kind::Heic | Kind::Raw) => return Err(Error::Decode(e)),
            Err(e) => log::debug!("ImageIO failed ({e}); trying Rust decoders"),
        }
    }
    #[cfg(windows)]
    if let Some(p) = heic {
        let img = crate::wic::decode(data, max, MAX_HEIC_PIXELS).map_err(|e| {
            if e.is_bad_data() {
                Error::Decode(e.to_string())
            } else {
                Error::Unavailable(e.to_string())
            }
        })?;
        let steps = remaining_steps(&crate::heif::primary_transforms(data), p.applies_rotation, p.applies_mirror);
        return Ok((apply_transforms(img, &steps), "wic"));
    }
    match kind {
        Kind::Jpeg => jpeg_scaled(data, max).map(|i| (i, "jpeg-scaled")),
        Kind::Heic => Err(Error::Decode("HEIC is not supported on this platform yet".into())),
        Kind::Other => generic(data, max).map(|i| (i, "generic")),
        Kind::Raw => Err(Error::Decode("no picture in this RAW file".into())),
        Kind::Video => Err(Error::Decode("videos are never read whole".into())),
    }
}

fn finish(img: RgbImage, method: &'static str) -> Thumb {
    let img = fit(img, MAX_SIZE);
    let (w, h) = img.dimensions();
    let mut jpeg = Vec::with_capacity(16 * 1024);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82);
    enc.encode_image(&img).expect("encoding to memory cannot fail");
    Thumb { jpeg, w, h, method, taken: None }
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
    /// Capture time as recorded (camera's local time), normalised by `taken::exif`.
    taken: Option<String>,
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
    // Returns (tag -> value) for SHORT/LONG entries, and the next-IFD offset. ASCII
    // entries are returned as (tag, offset or inline bytes, count) in `ascii`.
    let mut ascii: Vec<(u32, u32, u32)> = Vec::new();
    let mut read_ifd = |off: u32, ascii: &mut Vec<(u32, u32, u32)>| -> io::Result<Option<(Vec<(u32, u32)>, u32)>> {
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
            // Capture dates: ASCII "YYYY:MM:DD HH:MM:SS\0" (20 bytes, stored elsewhere).
            // Not DateTime (0x0132): that is when the file was last changed.
            if typ == 2 && matches!(tag, 0x9003 | 0x9004) && (20..=64).contains(&count) {
                ascii.push((tag, u32_(e, 8), count));
                continue;
            }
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

    let Some((ifd0, next)) = read_ifd(u32_(&h, 4), &mut ascii)? else { return Ok(None) };
    let orientation = get(&ifd0, 0x0112).unwrap_or(1);
    let mut main_dims = None;
    if let Some(exif_off) = get(&ifd0, 0x8769) {
        if let Some((exif, _)) = read_ifd(exif_off, &mut ascii)? {
            if let (Some(w), Some(h)) = (get(&exif, 0xA002), get(&exif, 0xA003)) {
                if w > 0 && h > 0 {
                    main_dims = Some((w, h));
                }
            }
        }
    }
    let mut thumb = None;
    if next != 0 {
        if let Some((ifd1, _)) = read_ifd(next, &mut Vec::new())? {
            if let (Some(o), Some(l)) = (get(&ifd1, 0x0201), get(&ifd1, 0x0202)) {
                if l > 0 && o as u64 + l as u64 <= len {
                    thumb = Some((base + o as u64, l as usize));
                }
            }
        }
    }
    // Taken: DateTimeOriginal, else DateTimeDigitized (never the IFD0 DateTime,
    // which edits and exports change). The
    // strings sit next to the IFDs, in bytes the block cache usually holds already.
    let mut taken = None;
    for tag in [0x9003, 0x9004] {
        let Some(&(_, off, count)) = ascii.iter().find(|a| a.0 == tag) else { continue };
        if off as u64 + count as u64 > len {
            continue;
        }
        if let Some(t) = crate::taken::exif(&read(base + off as u64, count as usize)?) {
            taken = Some(t);
            break;
        }
    }
    Ok(Some(ExifInfo { orientation, taken, main_dims, thumb }))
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
    Ok(Some(Thumb { taken: Some(info.taken.unwrap_or_default()), ..finish(img, "exif") }))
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

// ---------------------------------------------------------------- RAW

/// Small enough to be read for a thumbnail along with the quick ones.
const RAW_SMALL: u64 = 96 * 1024;
const RAW_QUICK: u64 = 1024 * 1024;
/// A picture this large is good enough for the large view (else the RAW data itself is
/// developed, where the system can).
const RAW_ENOUGH: u32 = 1000;

/// Where the pictures are, and what the largest one says that the file itself does not.
fn raw_info(src: &mut Source) -> io::Result<Option<crate::raw::Info>> {
    let Some(mut i) = crate::raw::info(src)? else { return Ok(None) };
    if i.taken.is_none() || i.orientation.is_none() {
        if let Some(e) = raw_exif(src, &i)? {
            i.taken = i.taken.or(e.taken);
            i.orientation = i.orientation.or(Some(e.orientation));
            i.dims = i.dims.or(e.main_dims);
        }
    }
    if i.dims.is_none() {
        if let Some(p) = i.pics.iter_mut().rev().find(|p| p.form == crate::raw::Form::Jpeg) {
            if crate::raw::check(src, p)? {
                i.dims = Some((p.w, p.h));
            }
        }
    }
    Ok(Some(i))
}

/// The EXIF part of the largest picture (RAF and RW2 have a whole JPEG file in them).
fn raw_exif(src: &mut Source, i: &crate::raw::Info) -> io::Result<Option<ExifInfo>> {
    match i.pics.iter().rev().find(|p| p.form == crate::raw::Form::Jpeg) {
        Some(p) => read_exif(|o, l| src.read_range(p.off + o, l)),
        None => Ok(None),
    }
}

/// Quick: the smallest embedded picture that will do.
fn raw_thumb(src: &mut Source) -> Result<Option<Thumb>, Error> {
    let Some(i) = raw_info(src)? else { return Ok(None) };
    let small = i.pics.iter().filter(|p| p.len <= RAW_SMALL);
    let more = i.pics.iter().filter(|p| p.len > RAW_SMALL && p.len <= RAW_QUICK);
    let mut found = None;
    for p in small {
        found = raw_decode(src, &i, p, MAX_SIZE, MIN_EMBEDDED)?;
        if found.is_some() {
            break;
        }
    }
    if found.is_none() {
        // The small one inside the large one.
        if let Some(ExifInfo { thumb: Some((off, len)), main_dims, .. }) = raw_exif(src, &i)? {
            let at = i.pics.iter().rev().find(|p| p.form == crate::raw::Form::Jpeg).map_or(0, |p| p.off) + off;
            let p = crate::raw::Pic { off: at, len: len as u64, w: 0, h: 0, form: crate::raw::Form::Jpeg };
            let i = crate::raw::Info { dims: main_dims.or(i.dims), orientation: i.orientation, ..Default::default() };
            found = raw_decode(src, &i, &p, MAX_SIZE, MIN_EMBEDDED)?;
        }
    }
    for p in more {
        if found.is_some() {
            break;
        }
        found = raw_decode(src, &i, p, MAX_SIZE, MIN_EMBEDDED)?;
    }
    Ok(found.map(|img| Thumb { taken: Some(i.taken.unwrap_or_default()), ..finish(img, "raw-embedded") }))
}

/// One embedded picture, upright, at most `max` pixels. `None`: not usable, or smaller
/// than `min`.
fn raw_decode(src: &mut Source, i: &crate::raw::Info, p: &crate::raw::Pic, max: u32, min: u32) -> io::Result<Option<RgbImage>> {
    let mut p = *p;
    if !crate::raw::check(src, &mut p)? || p.long() < min {
        return Ok(None);
    }
    let bytes = if p.len <= RAW_SMALL { src.read_range(p.off, p.len as usize)? } else { src.read_part(p.off, p.len as usize)? };
    let mut own = 1;
    let img = match p.form {
        crate::raw::Form::Rgb => RgbImage::from_raw(p.w, p.h, bytes),
        crate::raw::Form::Jpeg => {
            own = exif_in(&bytes).map_or(1, |e| e.orientation);
            #[cfg(windows)]
            let r = decode_scaled(&bytes, Kind::Jpeg, max, true, None);
            #[cfg(not(windows))]
            let r = decode_scaled(&bytes, Kind::Jpeg, max, true);
            r.ok().map(|r| r.0)
        }
    };
    let Some(mut img) = img else { return Ok(None) };
    // What the decoder turned by the picture's own word is turned back: the word of the
    // whole file counts.
    if own != 1 {
        img = orient(img, match own {
            6 => 8,
            8 => 6,
            o => o,
        });
    }
    // The small ones are 4:3 with black bars.
    if p.long() <= 200 {
        img = crop_letterbox(img, i.dims);
    }
    let o = i.orientation.unwrap_or(own);
    // (Some phones and converters store the picture upright already, and the RAW data
    // lying: then there is nothing to turn.)
    let upright = (5..=8).contains(&o) && i.dims.is_some_and(|d| (d.0 > d.1) != (p.w > p.h) && p.w != p.h && d.0 != d.1);
    Ok(Some(fit(if upright { img } else { orient(img, o) }, max)))
}

fn exif_in(data: &[u8]) -> Option<ExifInfo> {
    read_exif(|off, len| {
        let s = (off as usize).min(data.len());
        Ok(data[s..s.saturating_add(len).min(data.len())].to_vec())
    })
    .ok()
    .flatten()
}

/// The embedded picture that fits `max` best, and when the photo was taken. Where there
/// is none to speak of, the system may know the camera (macOS; reads the whole file).
fn raw_picture(src: &mut Source, max: u32, large: bool) -> Result<(RgbImage, String), Error> {
    let i = raw_info(src)?.unwrap_or_default();
    let mut pics = Vec::new();
    for p in &i.pics {
        let mut p = *p;
        if crate::raw::check(src, &mut p)? {
            pics.push(p);
        }
    }
    // The smallest that is large enough first, then the larger ones, then the others
    // from the largest down.
    pics.sort_by_key(|p| if p.long() >= max { (0, p.long()) } else { (1, u32::MAX - p.long()) });
    let taken = i.taken.clone().unwrap_or_default();
    let enough = if large { max.min(RAW_ENOUGH) } else { MIN_EMBEDDED };
    for p in pics.iter().filter(|p| p.long() >= enough) {
        if let Some(img) = raw_decode(src, &i, p, max, 0)? {
            return Ok((img, taken));
        }
    }
    let mut why = Error::Decode("no picture in this RAW file".into());
    #[cfg(target_os = "macos")]
    if src.size <= crate::reader::MAX_FULL_READ {
        let data = src.read_all()?;
        match decode_scaled(&data, Kind::Raw, max, large) {
            Ok((img, _)) if img.width().max(img.height()) >= MIN_EMBEDDED => return Ok((img, taken)),
            Ok(_) => {}
            Err(e) => why = e,
        }
    }
    // Better a small one than none.
    for p in pics.iter().filter(|p| p.long() < enough && p.long() >= MIN_EMBEDDED) {
        if let Some(img) = raw_decode(src, &i, p, max, 0)? {
            return Ok((img, taken));
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = &mut why;
    Err(why)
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

fn jpeg_scaled(data: &[u8], max: u32) -> Result<RgbImage, Error> {
    let orientation = read_exif(|off, len| {
        let s = (off as usize).min(data.len());
        let e = (s + len).min(data.len());
        Ok(data[s..e].to_vec())
    })
    .ok()
    .flatten()
    .map(|i| i.orientation)
    .unwrap_or(1);
    let img = decode_jpeg(data, Some(max.min(u16::MAX as u32) as u16))?;
    Ok(orient(fit(img, max), orientation))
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

fn generic(data: &[u8], max: u32) -> Result<RgbImage, Error> {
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
    let img = img.thumbnail(max, max);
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
pub(crate) mod tests {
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

    /// Interlaced Motion JPEG-A: two pictures of half the height in one frame.
    #[test]
    fn interlaced_motion_jpeg_has_its_full_height() {
        let (file, _, _) = crate::video::tests::sample_video(8192, false, false);
        let moov_at = file.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let mut info = crate::video::parse_moov(&file[moov_at + 8..]).unwrap();
        (info.codec, info.width, info.height) = (*b"mjpa", 640, 480);
        let jpeg = |h: u32| {
            let img = RgbImage::from_fn(640, h, |x, y| image::Rgb(match (x < 320, y < h / 2) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 0, 255],
                (true, false) => [0, 255, 0],
                (false, false) => [255, 255, 0],
            }));
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode_image(&img).unwrap();
            out
        };
        for frame in [[jpeg(240), jpeg(240)].concat(), jpeg(480)] {
            let img = motion_jpeg(&info, &frame, 256).unwrap();
            assert_eq!((img.dimensions(), quadrants(&img).as_str()), ((256, 192), "rbgy"));
        }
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
            // Older cameras. (0: made on every system.)
            ("clip-mjpeg.mov", "rbgy", (64, 32), 0),
            // MPEG-4: the Mac's own decoder; a plain video tile on Windows.
            #[cfg(target_os = "macos")]
            ("clip-mpeg4.mov", "rbgy", (64, 32), 0),
            // ...with a clock of 16 (see `vt::mpeg4_clock_fixed`).
            #[cfg(target_os = "macos")]
            ("clip-mpeg4-16.mov", "rbgy", (64, 32), 0),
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

    /// A JPEG of `img` with an EXIF block: orientation, an optional capture time
    /// (DateTimeOriginal) and an optional embedded thumbnail.
    pub(crate) fn exif_jpeg(img: &RgbImage, orientation: u16, date: Option<&str>, thumb: Option<&[u8]>) -> Vec<u8> {
        let dates: Vec<(u16, &str)> = date.map(|d| (0x9003, d)).into_iter().collect();
        exif_jpeg_dates(img, orientation, &dates, thumb)
    }

    /// Like `exif_jpeg`, with any date tags (DateTimeOriginal 0x9003, Digitized
    /// 0x9004, DateTime 0x0132) in the EXIF IFD, in the order given.
    pub(crate) fn exif_jpeg_dates(img: &RgbImage, orientation: u16, dates: &[(u16, &str)], thumb: Option<&[u8]>) -> Vec<u8> {
        let mut main = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut main, 95).encode_image(img).unwrap();
        // Big-endian TIFF: IFD0 (orientation, EXIF pointer) at 8, EXIF IFD, IFD1, then data.
        let ifd = |entries: &[(u16, u16, u32, u32)], next: u32| {
            let mut b = (entries.len() as u16).to_be_bytes().to_vec();
            for &(tag, typ, count, val) in entries {
                b.extend_from_slice(&tag.to_be_bytes());
                b.extend_from_slice(&typ.to_be_bytes());
                b.extend_from_slice(&count.to_be_bytes());
                // A SHORT value sits in the first two bytes of the field.
                if typ == 3 && count == 1 {
                    b.extend_from_slice(&(val as u16).to_be_bytes());
                    b.extend_from_slice(&[0, 0]);
                } else {
                    b.extend_from_slice(&val.to_be_bytes());
                }
            }
            b.extend_from_slice(&next.to_be_bytes());
            b
        };
        let ifd0_len = 2 + 12 * 2 + 4;
        let exif_off = 8 + ifd0_len as u32;
        let n = dates.len().max(1) as u32;
        let exif_len = 2 + 12 * n + 4;
        let ifd1_off = exif_off + exif_len;
        let ifd1_len = 2 + 12 * 2 + 4;
        let date_off = ifd1_off + ifd1_len;
        let mut date_bytes = Vec::new();
        let mut entries = Vec::new();
        for (tag, d) in dates {
            let b = [d.as_bytes(), b"\0"].concat();
            entries.push((*tag, 2u16, b.len() as u32, date_off + date_bytes.len() as u32));
            date_bytes.extend_from_slice(&b);
        }
        if entries.is_empty() {
            // Without a date the EXIF IFD holds something else.
            entries.push((0xA002, 4, 1, img.width()));
        }
        let thumb_off = date_off + date_bytes.len() as u32;
        let mut tiff = b"MM\0\x2A\0\0\0\x08".to_vec();
        tiff.extend(ifd(&[(0x0112, 3, 1, orientation as u32), (0x8769, 4, 1, exif_off)], if thumb.is_some() { ifd1_off } else { 0 }));
        tiff.extend(ifd(&entries, 0));
        tiff.extend(ifd(&[(0x0201, 4, 1, thumb_off), (0x0202, 4, 1, thumb.map_or(0, |t| t.len() as u32))], 0));
        tiff.extend_from_slice(&date_bytes);
        tiff.extend_from_slice(thumb.unwrap_or_default());
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&main[2..]);
        out
    }

    fn source_of(bytes: &[u8], name: &str) -> (Source, std::path::PathBuf) {
        let p = std::env::temp_dir().join(format!("pv-taken-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        (Source::open(&p, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))).unwrap(), p)
    }

    #[test]
    fn capture_time_comes_with_the_thumbnail() {
        // Noisy, so the file is bigger than the head read at once.
        let big = RgbImage::from_fn(640, 480, |x, y| image::Rgb([(x * 7 ^ y * 13) as u8, (x * y) as u8, (x + y) as u8]));
        let mut small = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut small).encode_image(&RgbImage::from_pixel(160, 120, image::Rgb([1, 2, 3]))).unwrap();

        // Fast path (embedded thumbnail): the time is read from the same EXIF block,
        // so making the thumbnail reads not one byte more.
        let with = exif_jpeg(&big, 1, Some("2024:08:01 12:34:56"), Some(&small));
        let without = exif_jpeg(&big, 1, None, Some(&small));
        let (mut a, pa) = source_of(&with, "fast-a.jpg");
        let (mut b, pb) = source_of(&without, "fast-b.jpg");
        let ta = fast(&mut a, Kind::Jpeg).unwrap().unwrap();
        let tb = fast(&mut b, Kind::Jpeg).unwrap().unwrap();
        assert_eq!(ta.taken.as_deref(), Some("2024-08-01 12:34:56"));
        assert_eq!(tb.taken.as_deref(), Some(""), "looked, none recorded");
        assert!(with.len() > 64 * 1024);
        assert_eq!(a.bytes_read, b.bytes_read);
        assert_eq!(a.bytes_read, HEAD.load(std::sync::atomic::Ordering::Relaxed) as u64);

        // Whole-file path (no embedded thumbnail).
        let (mut c, pc) = source_of(&exif_jpeg(&big, 1, Some("2023:12:31 23:59:59"), None), "full.jpg");
        assert!(fast(&mut c, Kind::Jpeg).unwrap().is_none());
        assert_eq!(full(&mut c, Kind::Jpeg).unwrap().taken.as_deref(), Some("2023-12-31 23:59:59"));

        // Time only (for thumbnails made before times were kept): one block.
        let (mut d, pd) = source_of(&with, "only.jpg");
        assert_eq!(taken_only(&mut d, Kind::Jpeg).unwrap(), "2024-08-01 12:34:56");
        assert!(d.bytes_read <= 16 * 1024, "{}", d.bytes_read);
        let (mut e, pe) = source_of(b"\x89PNG\r\n\x1a\n not really", "x.png");
        assert_eq!(taken_only(&mut e, Kind::Other).unwrap(), "");
        for p in [pa, pb, pc, pd, pe] {
            std::fs::remove_file(p).ok();
        }
    }

    /// Only capture records count: DateTime (0x0132) is when the file was last
    /// changed (edited, exported), not when the photo was taken.
    #[test]
    fn modification_time_is_not_a_capture_time() {
        let img = RgbImage::from_pixel(64, 48, image::Rgb([9, 9, 9]));
        let with_tag = |tag: u16| {
            let mut f = exif_jpeg(&img, 1, Some("2025:12:01 10:00:00"), None);
            // exif_jpeg writes DateTimeOriginal; retag that entry.
            let at = f.windows(4).position(|w| w == [0x90, 0x03, 0, 2]).unwrap();
            f[at..at + 2].copy_from_slice(&tag.to_be_bytes());
            f
        };
        assert_eq!(taken_in_memory(&with_tag(0x9003), Kind::Jpeg).as_deref(), Some("2025-12-01 10:00:00"));
        assert_eq!(taken_in_memory(&with_tag(0x9004), Kind::Jpeg).as_deref(), Some("2025-12-01 10:00:00"));
        assert_eq!(taken_in_memory(&with_tag(0x0132), Kind::Jpeg), None);
    }

    /// DateTimeOriginal wins over DateTimeDigitized (a scan's digitized time is the
    /// scanning day), whatever their order in the file; DateTime is never used.
    #[test]
    fn capture_time_priority() {
        let img = RgbImage::from_pixel(64, 48, image::Rgb([9, 9, 9]));
        let (orig, digi, changed) = ((0x9003, "2001:02:03 04:05:06"), (0x9004, "2010:01:01 00:00:00"), (0x0132, "2025:12:01 10:00:00"));
        for dates in [vec![changed, digi, orig], vec![orig, digi, changed], vec![digi, orig]] {
            let f = exif_jpeg_dates(&img, 1, &dates, None);
            assert_eq!(taken_in_memory(&f, Kind::Jpeg).as_deref(), Some("2001-02-03 04:05:06"), "{dates:?}");
        }
        let f = exif_jpeg_dates(&img, 1, &[changed, digi], None);
        assert_eq!(taken_in_memory(&f, Kind::Jpeg).as_deref(), Some("2010-01-01 00:00:00"));
        // A placeholder original falls back to the digitized time, not the change time.
        let f = exif_jpeg_dates(&img, 1, &[(0x9003, "0000:00:00 00:00:00"), changed], None);
        assert_eq!(taken_in_memory(&f, Kind::Jpeg), None);
    }

    #[test]
    fn broken_exif_dates_do_not_panic() {
        let img = RgbImage::from_pixel(64, 48, image::Rgb([9, 9, 9]));
        let good = exif_jpeg(&img, 1, Some("2024:08:01 12:34:56"), None);
        for cut in (0..good.len().min(400)).step_by(3) {
            let _ = taken_in_memory(&good[..cut], Kind::Jpeg);
            let mut bad = good.clone();
            bad[cut] ^= 0xFF;
            let _ = taken_in_memory(&bad, Kind::Jpeg);
        }
        assert_eq!(taken_in_memory(&good, Kind::Jpeg).as_deref(), Some("2024-08-01 12:34:56"));
    }

    #[test]
    fn views_are_upright_and_bounded() {
        let img = quad_image();
        // EXIF orientation 6: shown turned a quarter clockwise.
        let file = exif_jpeg(&img, 6, None, None);
        let (mut src, p) = source_of(&file, "view.jpg");
        let v = view(&mut src, Kind::Jpeg, 2048).unwrap();
        assert_eq!((v.dimensions(), quadrants(&v).as_str()), ((32, 64), "gryb"));
        // Our own decoder path (Windows/Linux JPEGs) agrees.
        let v = jpeg_scaled(&file, 2048).unwrap();
        assert_eq!((v.dimensions(), quadrants(&v).as_str()), ((32, 64), "gryb"));
        // Never bigger than asked (but not below 64).
        let big = RgbImage::from_fn(1200, 800, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 0]));
        let (mut s2, p2) = source_of(&exif_jpeg(&big, 1, None, None), "big.jpg");
        let v = view(&mut s2, Kind::Jpeg, 300).unwrap();
        assert!(v.width().max(v.height()) <= 300 && v.width().max(v.height()) >= 150, "{:?}", v.dimensions());
        // A file with a small embedded preview: the view is made from the image
        // itself, not by enlarging the preview.
        let mut small = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut small).encode_image(&RgbImage::from_pixel(160, 120, image::Rgb([0, 0, 0]))).unwrap();
        let (mut s4, p4) = source_of(&exif_jpeg(&big, 1, None, Some(&small)), "embedded.jpg");
        let v = view(&mut s4, Kind::Jpeg, 1024).unwrap();
        assert_eq!(v.width(), 1024, "{:?}", v.dimensions());
        assert!(v.pixels().any(|p| p[0] > 100 && p[1] > 100), "the picture, not the black preview");
        std::fs::remove_file(p4).ok();
        // A big request is limited too.
        assert!(VIEW_MAX <= 4096);
        // Cancelled: the read stops.
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        assert!(Source::open(&p2, cancel).is_err());
        // Broken files fail cleanly.
        let (mut s3, p3) = source_of(&file[..file.len() / 3], "cut.jpg");
        let _ = view(&mut s3, Kind::Jpeg, 512);
        for f in [p, p2, p3] {
            std::fs::remove_file(f).ok();
        }
    }
}
