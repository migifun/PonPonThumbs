//! macOS VideoToolbox (the system's video decoders) via plain C FFI: one key frame
//! of a video whose codec ImageIO does not take as a still (MPEG-4 of older
//! cameras and phones, ProRes, DV, ...). Works on bytes in memory only: the file is
//! read by `video.rs`, as for every other video.

#![allow(non_upper_case_globals)]

use crate::imageio::Cf;
use image::RgbImage;
use std::ffi::c_void;

type CFTypeRef = *const c_void;

#[repr(C)]
struct CallbackRecord {
    callback: extern "C" fn(*mut c_void, *mut c_void, i32, u32, CFTypeRef, CMTime, CMTime),
    refcon: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
struct Dimensions {
    width: i32,
    height: i32,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorNull: CFTypeRef;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    static kCMImageDescriptionFlavor_ISOFamily: CFTypeRef;
    fn CMVideoFormatDescriptionCreateFromBigEndianImageDescriptionData(
        alloc: CFTypeRef,
        data: *const u8,
        size: usize,
        encoding: u32,
        flavor: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CMVideoFormatDescriptionGetDimensions(desc: CFTypeRef) -> Dimensions;
    fn CMBlockBufferCreateWithMemoryBlock(
        alloc: CFTypeRef,
        block: *const c_void,
        len: usize,
        block_alloc: CFTypeRef,
        custom: *const c_void,
        offset: usize,
        data_len: usize,
        flags: u32,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CMSampleBufferCreateReady(
        alloc: CFTypeRef,
        data: CFTypeRef,
        desc: CFTypeRef,
        samples: isize,
        timings: isize,
        timing: *const c_void,
        sizes: isize,
        size: *const usize,
        out: *mut CFTypeRef,
    ) -> i32;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTDecompressionSessionCreate(
        alloc: CFTypeRef,
        desc: CFTypeRef,
        spec: CFTypeRef,
        attrs: CFTypeRef,
        callback: *const CallbackRecord,
        out: *mut CFTypeRef,
    ) -> i32;
    fn VTDecompressionSessionDecodeFrame(session: CFTypeRef, sample: CFTypeRef, flags: u32, refcon: *mut c_void, info: *mut u32) -> i32;
    fn VTDecompressionSessionWaitForAsynchronousFrames(session: CFTypeRef) -> i32;
    fn VTDecompressionSessionInvalidate(session: CFTypeRef);
    fn VTCreateCGImageFromCVPixelBuffer(pixels: CFTypeRef, options: CFTypeRef, out: *mut CFTypeRef) -> i32;
}

/// A decoder session is invalidated before it is released, so no callback comes later.
struct Session(Cf);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { VTDecompressionSessionInvalidate(self.0 .0) };
    }
}

extern "C" fn got_frame(refcon: *mut c_void, _: *mut c_void, status: i32, _: u32, image: CFTypeRef, _: CMTime, _: CMTime) {
    if status == 0 && !image.is_null() {
        // The first picture is kept (one frame goes in).
        let slot = unsafe { &mut *(refcon as *mut CFTypeRef) };
        if slot.is_null() {
            *slot = unsafe { CFRetain(image) };
        }
    }
}

/// Largest side decoded (8K).
const MAX_SIDE: i32 = 8192;

/// Decodes one key frame. `entry`: the whole sample entry box of the track (`stsd`),
/// which carries the decoder's settings. The picture is as stored (not turned).
pub fn decode_frame(entry: &[u8], frame: &[u8]) -> Result<RgbImage, String> {
    let fixed = mpeg4_clock_fixed(entry);
    let entry = fixed.as_deref().unwrap_or(entry);
    // QuickTime files first; MP4 describes some codecs slightly differently.
    decode_with(entry, frame, std::ptr::null()).or_else(|_| decode_with(entry, frame, unsafe { kCMImageDescriptionFlavor_ISOFamily }))
}

fn decode_with(entry: &[u8], frame: &[u8], flavor: CFTypeRef) -> Result<RgbImage, String> {
    if frame.is_empty() || entry.len() < 86 {
        return Err("nothing to decode".into());
    }
    let ok = |what: &str, st: i32, p: CFTypeRef| if st == 0 && !p.is_null() { Ok(Cf(p)) } else { Err(format!("{what}: {st}")) };
    let null = std::ptr::null();
    unsafe {
        let mut p: CFTypeRef = null;
        let st = CMVideoFormatDescriptionCreateFromBigEndianImageDescriptionData(null, entry.as_ptr(), entry.len(), 0, flavor, &mut p);
        let desc = ok("format", st, p)?;
        let Dimensions { width: w, height: h } = CMVideoFormatDescriptionGetDimensions(desc.0);
        if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
            return Err(format!("bad size {w}x{h}"));
        }
        // `frame` outlives every use below (nothing is copied or freed).
        let mut p: CFTypeRef = null;
        let st = CMBlockBufferCreateWithMemoryBlock(null, frame.as_ptr() as _, frame.len(), kCFAllocatorNull, null, 0, frame.len(), 0, &mut p);
        let block = ok("block", st, p)?;
        let (mut p, size): (CFTypeRef, usize) = (null, frame.len());
        let st = CMSampleBufferCreateReady(null, block.0, desc.0, 1, 0, null, 1, &size, &mut p);
        let sample = ok("sample", st, p)?;

        // Set by the callback. Declared before the session, so it outlives it.
        let mut picture: CFTypeRef = null;
        let slot: *mut CFTypeRef = &mut picture;
        let cb = CallbackRecord { callback: got_frame, refcon: slot as *mut c_void };
        let mut p: CFTypeRef = null;
        let st = VTDecompressionSessionCreate(null, desc.0, null, null, &cb, &mut p);
        let session = Session(ok("no decoder", st, p)?);
        let st = VTDecompressionSessionDecodeFrame(session.0 .0, sample.0, 0, std::ptr::null_mut(), std::ptr::null_mut());
        VTDecompressionSessionWaitForAsynchronousFrames(session.0 .0);
        drop(session);
        let picture = ok("decode", st, *slot)?;
        let mut p: CFTypeRef = null;
        let st = VTCreateCGImageFromCVPixelBuffer(picture.0, null, &mut p);
        let img = ok("picture", st, p)?;
        crate::imageio::to_rgb(img.0)
    }
}

/// macOS (seen on 26) decodes MPEG-4 video to garbage when its clock
/// (`vop_time_increment_resolution`) is a power of two, e.g. 16 for the 16 pictures
/// a second of old phone clips: it takes the time in each frame's header to be one
/// bit longer than it is. With one less (15) the length comes out right, and the time
/// itself does not matter for a single picture. `None`: nothing to change.
fn mpeg4_clock_fixed(entry: &[u8]) -> Option<Vec<u8>> {
    if entry.get(4..8) != Some(b"mp4v") {
        return None;
    }
    // The video object layer header (start code 00 00 01 20-2F) in the `esds` box.
    let vol = 4 + entry.windows(4).position(|w| w[..3] == [0, 0, 1] && (0x20..0x30).contains(&w[3]))?;
    let bits = |at: usize, n: usize| -> Option<u32> {
        (at..at + n).try_fold(0u32, |v, i| Some(v << 1 | (entry.get(vol + i / 8)? >> (7 - i % 8) & 1) as u32))
    };
    let mut at = 1 + 8; // random access, type
    at += if bits(at, 1)? == 1 { 1 + 4 + 3 } else { 1 }; // version, priority
    at += if bits(at, 4)? == 15 { 4 + 16 } else { 4 }; // pixel shape
    if bits(at, 1)? == 1 {
        at += 1 + 2 + 1; // chroma format, low delay
        at += if bits(at, 1)? == 1 { 1 + 79 } else { 1 }; // buffer sizes
    } else {
        at += 1;
    }
    at += 2 + 1; // shape, marker
    let clock = bits(at, 16)?;
    if clock < 4 || !clock.is_power_of_two() {
        return None;
    }
    let mut out = entry.to_vec();
    for i in 0..16 {
        let (byte, mask) = (vol + (at + i) / 8, 1u8 << (7 - (at + i) % 8));
        let on = (clock - 1) >> (15 - i) & 1 == 1;
        *out.get_mut(byte)? = if on { out[byte] | mask } else { out[byte] & !mask };
    }
    Some(out)
}
