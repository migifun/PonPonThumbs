//! macOS ImageIO (the OS's own image decoder) via plain C FFI.
//!
//! Used for HEIC (HEVC) and as the main full decoder on macOS.
//! Note: given a file, ImageIO reads the *whole* file even when it only needs the
//! embedded thumbnail, so for HEIC we cut the thumbnail out ourselves (see heif.rs)
//! and give ImageIO only those bytes.

#![allow(non_upper_case_globals, non_camel_case_types)]

use image::RgbImage;
use std::ffi::c_void;

type CFTypeRef = *const c_void;
type CFIndex = isize;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}


#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: CFIndex,
        kcb: *const c_void,
        vcb: *const c_void,
    ) -> CFTypeRef;
    fn CFNumberCreate(alloc: CFTypeRef, the_type: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFDataCreateWithBytesNoCopy(alloc: CFTypeRef, bytes: *const u8, len: CFIndex, dealloc: CFTypeRef) -> CFTypeRef;
    static kCFAllocatorNull: CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: CFTypeRef;
    fn CGImageGetWidth(img: CFTypeRef) -> usize;
    fn CGImageGetHeight(img: CFTypeRef) -> usize;
    fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        w: usize,
        h: usize,
        bpc: usize,
        bpr: usize,
        space: CFTypeRef,
        info: u32,
    ) -> CFTypeRef;
    fn CGContextSetRGBFillColor(ctx: CFTypeRef, r: f64, g: f64, b: f64, a: f64);
    fn CGContextFillRect(ctx: CFTypeRef, rect: CGRect);
    fn CGContextDrawImage(ctx: CFTypeRef, rect: CGRect, img: CFTypeRef);
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    static kCGImageSourceShouldCache: CFTypeRef;
    static kCGImageSourceCreateThumbnailFromImageIfAbsent: CFTypeRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CFTypeRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFTypeRef;
    static kCGImageSourceCreateThumbnailWithTransform: CFTypeRef;
    fn CGImageSourceCreateWithData(data: CFTypeRef, options: CFTypeRef) -> CFTypeRef;
    fn CGImageSourceCreateThumbnailAtIndex(src: CFTypeRef, index: usize, options: CFTypeRef) -> CFTypeRef;
}

const kCFNumberSInt32Type: CFIndex = 3;
const kCGImageAlphaNoneSkipLast: u32 = 5;

/// Releases a CF object when dropped.
pub(crate) struct Cf(pub(crate) CFTypeRef);
impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> Cf {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let vals: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    Cf(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            pairs.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void,
        )
    })
}

fn thumb_options(max: u32, always: bool) -> Cf {
    let n = max as i32;
    let num = Cf(unsafe { CFNumberCreate(std::ptr::null(), kCFNumberSInt32Type, &n as *const i32 as *const c_void) });
    unsafe {
        let (t, f) = (kCFBooleanTrue, kCFBooleanFalse);
        dict(&[
            (kCGImageSourceShouldCache, f),
            // A large picture must come from the image itself, not from the small
            // preview embedded in it.
            (if always { kCGImageSourceCreateThumbnailFromImageAlways } else { kCGImageSourceCreateThumbnailFromImageIfAbsent }, t),
            (kCGImageSourceThumbnailMaxPixelSize, num.0),
            (kCGImageSourceCreateThumbnailWithTransform, t),
        ])
    }
}

/// Draws a CGImage into an sRGB RGB buffer (transparent areas become white).
pub(crate) fn to_rgb(img: CFTypeRef) -> Result<RgbImage, String> {
    unsafe {
        let w = CGImageGetWidth(img);
        let h = CGImageGetHeight(img);
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(format!("bad size {w}x{h}"));
        }
        let mut buf = vec![0u8; w * h * 4];
        let cs = Cf(CGColorSpaceCreateWithName(kCGColorSpaceSRGB));
        let ctx = Cf(CGBitmapContextCreate(
            buf.as_mut_ptr() as *mut c_void,
            w,
            h,
            8,
            w * 4,
            cs.0,
            kCGImageAlphaNoneSkipLast,
        ));
        if ctx.0.is_null() {
            return Err("CGBitmapContextCreate failed".into());
        }
        let rect = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } };
        CGContextSetRGBFillColor(ctx.0, 1.0, 1.0, 1.0, 1.0);
        CGContextFillRect(ctx.0, rect);
        CGContextDrawImage(ctx.0, rect, img);
        drop(ctx);
        let rgb: Vec<u8> = buf.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        RgbImage::from_raw(w as u32, h as u32, rgb).ok_or_else(|| "buffer".into())
    }
}

/// Decodes a whole file already in memory into a thumbnail (ImageIO subsamples while decoding).
pub fn decode_thumbnail(data: &[u8], max: u32) -> Result<RgbImage, String> {
    decode_image(data, max, false)
}

/// Like `decode_thumbnail`; `large` makes ImageIO decode the image itself even if
/// the file embeds a small preview.
pub fn decode_image(data: &[u8], max: u32, large: bool) -> Result<RgbImage, String> {
    unsafe {
        let cfdata = Cf(CFDataCreateWithBytesNoCopy(std::ptr::null(), data.as_ptr(), data.len() as CFIndex, kCFAllocatorNull));
        let no_cache = dict(&[(kCGImageSourceShouldCache, kCFBooleanFalse)]);
        let source = Cf(CGImageSourceCreateWithData(cfdata.0, no_cache.0));
        if source.0.is_null() {
            return Err("not an image".into());
        }
        let opts = thumb_options(max, large);
        let img = Cf(CGImageSourceCreateThumbnailAtIndex(source.0, 0, opts.0));
        if img.0.is_null() {
            return Err("ImageIO could not decode".into());
        }
        to_rgb(img.0)
    }
}
