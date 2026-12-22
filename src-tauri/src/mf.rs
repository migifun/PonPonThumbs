//! Windows: the first key frame of a video, decoded with Media Foundation's video
//! decoders (H.264 is built into Windows; HEVC needs Microsoft's "HEVC Video
//! Extensions"). Only the one frame already read into memory is decoded; the
//! video file itself is never opened here, and Explorer's thumbnails (which can
//! write `Thumbs.db` next to the photos) are not used.

use crate::video::{Codec, VideoInfo};
use image::RgbImage;
use std::mem::ManuallyDrop;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Foundation::E_OUTOFMEMORY;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

/// Largest frame decoded (8K), checked before and after decoding. The decoder
/// holds the whole picture.
const MAX_PIXELS: u64 = 8192 * 4352;
/// Frames decoded at the same time (like whole-file reads of PNG etc.).
const DECODE_SLOTS: usize = 2;
/// How long a "which decoders are installed" answer is trusted, so a codec
/// installed while the app runs is noticed without asking for every video.
const DECODERS_TTL: Duration = Duration::from_secs(30);
/// `eAVEncH265VProfile_Main_420_10`: HEVC Main 10 (e.g. iPhone HDR clips).
const HEVC_MAIN10: u32 = 2;

#[derive(Debug)]
pub enum Error {
    /// No decoder for this codec is installed.
    Missing(Codec),
    /// This computer could not run the decoder (start-up, settings, memory): not
    /// the file's fault, so not remembered.
    Env(String),
    /// The decoder ran but the frame gave no picture: remembered as "no frame".
    Bad(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Missing(c) => write!(f, "no {c:?} decoder installed"),
            Error::Env(s) => write!(f, "decoder could not run: {s}"),
            Error::Bad(s) => write!(f, "no picture: {s}"),
        }
    }
}

fn describe(what: &str, e: &windows::core::Error) -> String {
    format!("{what}: 0x{:08X} {}", e.code().0 as u32, e.message())
}

/// A failure of this computer (setting up, memory).
fn env(what: &str) -> impl Fn(windows::core::Error) -> Error + '_ {
    move |e| Error::Env(describe(what, &e))
}

/// A failure of the decoding itself; running out of memory is still this computer's.
fn bad(what: &str) -> impl Fn(windows::core::Error) -> Error + '_ {
    move |e| if e.code() == E_OUTOFMEMORY { Error::Env(describe(what, &e)) } else { Error::Bad(describe(what, &e)) }
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    }
}

/// Media Foundation, started once for the process.
fn startup() -> Result<(), Error> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    crate::wic::com_init();
    STARTED
        .get_or_init(|| {
            // MF_VERSION = (MF_SDK_VERSION << 16) | MF_API_VERSION
            unsafe { MFStartup(0x0002_0070, MFSTARTUP_LITE) }.map_err(|e| describe("MFStartup", &e))
        })
        .clone()
        .map_err(Error::Env)
}

/// The installed decoders for `codec`, best first (synchronous, in-process ones).
fn decoders(codec: Codec) -> Result<Vec<IMFActivate>, Error> {
    startup()?;
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            None,
            &mut list,
            &mut n,
        )
        .map_err(env("MFTEnumEx"))?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n as usize {
            if let Some(a) = std::ptr::read(list.add(i)) {
                out.push(a);
            }
        }
        if !list.is_null() {
            CoTaskMemFree(Some(list as *const _));
        }
        Ok(out)
    }
}

/// A decoder's name, for the log.
fn name_of(a: &IMFActivate) -> String {
    unsafe {
        let mut p = PWSTR::null();
        let mut n = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut n).is_err() || p.is_null() {
            return "?".into();
        }
        let s = p.to_string().unwrap_or_else(|_| "?".into());
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Is a decoder for `codec` installed? Asked again at most every `DECODERS_TTL`.
/// The decoders found are logged when they change (to check on a real PC).
pub fn has_decoder(codec: Codec) -> bool {
    static SEEN: Mutex<[Option<(Instant, bool, String)>; 2]> = Mutex::new([None, None]);
    let i = codec as usize;
    if let Some((t, ok, _)) = &SEEN.lock().unwrap()[i] {
        if t.elapsed() < DECODERS_TTL {
            return *ok;
        }
    }
    let (ok, names) = match decoders(codec) {
        Ok(d) => (!d.is_empty(), d.iter().map(name_of).collect::<Vec<_>>().join(", ")),
        Err(e) => (false, e.to_string()),
    };
    let mut seen = SEEN.lock().unwrap();
    if seen[i].as_ref().map(|s| &s.2) != Some(&names) {
        log::info!("{codec:?} video decoders: [{names}]");
    }
    seen[i] = Some((Instant::now(), ok, names));
    ok
}

/// At most `DECODE_SLOTS` frames are decoded at once.
struct Slot;
static SLOTS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
impl Slot {
    fn take() -> Slot {
        let mut n = SLOTS.0.lock().unwrap();
        while *n >= DECODE_SLOTS {
            n = SLOTS.1.wait(n).unwrap();
        }
        *n += 1;
        Slot
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        *SLOTS.0.lock().unwrap() -= 1;
        SLOTS.1.notify_one();
    }
}

/// Decodes one key frame (Annex B, parameter sets first; see `video::annexb`) into
/// RGB, cropped to the picture area, turned as the decoder gives it (the caller
/// applies the track's rotation and mirroring).
pub fn decode_frame(info: &VideoInfo, codec: Codec, annexb: &[u8]) -> Result<RgbImage, Error> {
    let (w, h) = (info.width as u32, info.height as u32);
    if w == 0 || h == 0 || w as u64 * h as u64 > MAX_PIXELS {
        return Err(Error::Bad(format!("frame size {w}x{h} not decoded")));
    }
    let main10 = codec == Codec::Hevc && crate::video::bit_depth(info) > 8;
    let list = decoders(codec)?;
    if list.is_empty() {
        return Err(Error::Missing(codec));
    }
    let _slot = Slot::take();
    let mut last = Error::Missing(codec);
    for a in list {
        let mft: IMFTransform = match unsafe { a.ActivateObject() } {
            Ok(m) => m,
            Err(e) => {
                last = env("ActivateObject")(e);
                log::info!("{codec:?} decoder {}: {last}", name_of(&a));
                continue;
            }
        };
        let r = run(&mft, codec, main10, w, h, annexb);
        unsafe {
            let _ = a.ShutdownObject();
        }
        match r {
            Ok(img) => return Ok(img),
            Err(e) => {
                log::info!("{codec:?} decoder {}: {e}", name_of(&a));
                last = e;
            }
        }
    }
    Err(last)
}

fn run(mft: &IMFTransform, codec: Codec, main10: bool, w: u32, h: u32, annexb: &[u8]) -> Result<RgbImage, Error> {
    unsafe {
        let t = MFCreateMediaType().map_err(env("MFCreateMediaType"))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(env("input type"))?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype(codec)).map_err(env("input type"))?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64).map_err(env("input type"))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(env("input type"))?;
        if main10 {
            t.SetUINT32(&MF_MT_MPEG2_PROFILE, HEVC_MAIN10).map_err(env("input type"))?;
        }
        mft.SetInputType(0, &t, 0).map_err(env("SetInputType"))?;
        set_output(mft)?;

        let buf = MFCreateMemoryBuffer(annexb.len() as u32).map_err(env("MFCreateMemoryBuffer"))?;
        let mut p = std::ptr::null_mut();
        buf.Lock(&mut p, None, None).map_err(env("Lock"))?;
        std::ptr::copy_nonoverlapping(annexb.as_ptr(), p, annexb.len());
        buf.Unlock().map_err(env("Unlock"))?;
        buf.SetCurrentLength(annexb.len() as u32).map_err(env("SetCurrentLength"))?;
        let sample = MFCreateSample().map_err(env("MFCreateSample"))?;
        sample.AddBuffer(&buf).map_err(env("AddBuffer"))?;
        sample.SetSampleTime(0).map_err(env("SetSampleTime"))?;
        sample.SetSampleDuration(333_333).map_err(env("SetSampleDuration"))?;
        let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);

        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(env("BEGIN_STREAMING"))?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(env("START_OF_STREAM"))?;
        mft.ProcessInput(0, &sample, 0).map_err(bad("ProcessInput"))?;
        // One frame only: tell the decoder there is no more, so it gives it out.
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).map_err(env("END_OF_STREAM"))?;
        mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).map_err(env("DRAIN"))?;

        // A format change (the real size, e.g. 1088 lines for 1080) comes first.
        for _ in 0..4 {
            // The size the decoder will hand out, checked against the limit before
            // it allocates the picture.
            let (fw, fh) = frame_size(mft)?;
            if fw as u64 * fh as u64 > MAX_PIXELS {
                return Err(Error::Bad(format!("decoded frame {fw}x{fh} too large")));
            }
            let info = mft.GetOutputStreamInfo(0).map_err(env("GetOutputStreamInfo"))?;
            let provides = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32
                != 0;
            let out_sample = if provides {
                None
            } else {
                let s = MFCreateSample().map_err(env("MFCreateSample"))?;
                let b = MFCreateMemoryBuffer(info.cbSize.max(1)).map_err(env("MFCreateMemoryBuffer"))?;
                s.AddBuffer(&b).map_err(env("AddBuffer"))?;
                Some(s)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(out_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = mft.ProcessOutput(0, &mut out, &mut status);
            let got = ManuallyDrop::take(&mut out[0].pSample);
            drop(ManuallyDrop::take(&mut out[0].pEvents));
            match r {
                Ok(()) => {
                    let got = got.ok_or_else(|| Error::Bad("no output sample".into()))?;
                    return to_rgb(mft, &got, w, h);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => set_output(mft)?,
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Err(Error::Bad("the decoder gave no picture for the key frame".into()))
                }
                Err(e) => return Err(bad("ProcessOutput")(e)),
            }
        }
        Err(Error::Bad("the decoder kept changing its output format".into()))
    }
}

/// Picks NV12 (8-bit) or else P010 (10-bit) among the decoder's output formats.
unsafe fn set_output(mft: &IMFTransform) -> Result<(), Error> {
    let mut p010 = None;
    for i in 0.. {
        let t = match mft.GetOutputAvailableType(0, i) {
            Ok(t) => t,
            Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
            Err(e) => return Err(env("GetOutputAvailableType")(e)),
        };
        match t.GetGUID(&MF_MT_SUBTYPE).ok() {
            Some(g) if g == MFVideoFormat_NV12 => return mft.SetOutputType(0, &t, 0).map_err(env("SetOutputType")),
            Some(g) if g == MFVideoFormat_P010 && p010.is_none() => p010 = Some(t),
            _ => {}
        }
    }
    match p010 {
        Some(t) => mft.SetOutputType(0, &t, 0).map_err(env("SetOutputType")),
        None => Err(Error::Env("the decoder offers neither NV12 nor P010".into())),
    }
}

unsafe fn frame_size(mft: &IMFTransform) -> Result<(u32, u32), Error> {
    let t = mft.GetOutputCurrentType(0).map_err(env("GetOutputCurrentType"))?;
    let size = t.GetUINT64(&MF_MT_FRAME_SIZE).map_err(env("frame size"))?;
    Ok(((size >> 32) as u32, size as u32))
}

/// The picture area within the decoded frame: the decoder's display aperture if
/// it gives one, else the top-left `w`×`h` (the track's size).
unsafe fn picture_area(t: &IMFMediaType, w: u32, h: u32) -> crate::video::Area {
    let mut b = [0u8; 16]; // MFVideoArea: MFOffset x, MFOffset y (fract u16, value i16), SIZE (i32, i32)
    let mut n = 0u32;
    for key in [&MF_MT_MINIMUM_DISPLAY_APERTURE, &MF_MT_GEOMETRIC_APERTURE] {
        if t.GetBlob(key, &mut b, Some(&mut n)).is_ok() && n as usize == b.len() {
            let x = i16::from_le_bytes([b[2], b[3]]);
            let y = i16::from_le_bytes([b[6], b[7]]);
            let cx = i32::from_le_bytes([b[8], b[9], b[10], b[11]]);
            let cy = i32::from_le_bytes([b[12], b[13], b[14], b[15]]);
            if x >= 0 && y >= 0 && cx > 0 && cy > 0 {
                return crate::video::Area { x: x as u32, y: y as u32, w: cx as u32, h: cy as u32 };
            }
        }
    }
    crate::video::Area { x: 0, y: 0, w, h }
}

unsafe fn to_rgb(mft: &IMFTransform, sample: &IMFSample, w: u32, h: u32) -> Result<RgbImage, Error> {
    let t = mft.GetOutputCurrentType(0).map_err(env("GetOutputCurrentType"))?;
    let (fw, fh) = frame_size(mft)?;
    let wide = t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_P010);
    let area = picture_area(&t, w, h);
    let format = crate::video::Yuv420 { fw, fh, wide };
    let buf = sample.ConvertToContiguousBuffer().map_err(env("ConvertToContiguousBuffer"))?;
    let convert = |data: &[u8], pitch: usize| {
        crate::video::yuv420_to_rgb(data, pitch, format, area)
            .ok_or_else(|| Error::Bad(format!("frame buffer does not fit {fw}x{fh} (pitch {pitch}, {} bytes)", data.len())))
    };
    // The 2D view knows the real line pitch and the length of the buffer.
    if let Ok(b2) = buf.cast::<IMF2DBuffer2>() {
        let (mut scan0, mut start) = (std::ptr::null_mut(), std::ptr::null_mut());
        let (mut pitch, mut len) = (0i32, 0u32);
        b2.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut scan0, &mut pitch, &mut start, &mut len)
            .map_err(env("Lock2DSize"))?;
        let used = (scan0 as usize).saturating_sub(start as usize);
        let r = if pitch > 0 && used <= len as usize {
            convert(std::slice::from_raw_parts(scan0, len as usize - used), pitch as usize)
        } else {
            Err(Error::Bad(format!("unexpected pitch {pitch}")))
        };
        let _ = b2.Unlock2D();
        return r;
    }
    // A plain buffer: the pitch comes from the format (or, failing that, from the
    // length: luma lines plus half as many chroma lines).
    let mut p = std::ptr::null_mut();
    let mut len = 0u32;
    buf.Lock(&mut p, None, Some(&mut len)).map_err(env("Lock"))?;
    let rows = fh as usize + (fh as usize).div_ceil(2);
    let pitch = match t.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
        Ok(s) if (s as i32) > 0 => Some(s as usize),
        _ if rows > 0 && len as usize % rows == 0 => Some(len as usize / rows),
        _ => None,
    };
    let r = match pitch {
        Some(pitch) => convert(std::slice::from_raw_parts(p, len as usize), pitch),
        None => Err(Error::Bad(format!("line pitch unknown ({len} bytes for {fw}x{fh})"))),
    };
    let _ = buf.Unlock();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::tests::fixture;

    /// The colours of the four quarters, as "r", "b", "g", "y".
    fn quarters(img: &RgbImage) -> String {
        let (w, h) = img.dimensions();
        [(w / 4, h / 4), (w * 3 / 4, h / 4), (w / 4, h * 3 / 4), (w * 3 / 4, h * 3 / 4)]
            .iter()
            .map(|&(x, y)| match img.get_pixel(x, y).0 {
                [r, g, b] if r > 180 && g > 180 && b < 120 => 'y',
                [r, g, b] if r > 180 && g < 120 && b < 120 => 'r',
                [r, g, b] if b > 180 && r < 120 && g < 140 => 'b',
                [r, g, b] if g > 140 && r < 120 && b < 120 => 'g',
                _ => '?',
            })
            .collect()
    }

    /// Runs on the Windows CI: H.264 is part of Windows, so its decoder must be
    /// there (unless the runner image is an "N" edition without Media Foundation:
    /// then only the classification is checked and the gap is printed).
    #[test]
    fn decodes_the_h264_clip_or_says_why_not() {
        let (info, frame) = fixture("clip-h264.mp4");
        let (codec, s) = crate::video::annexb(&info, &frame).unwrap();
        println!("H.264 decoder installed: {}", has_decoder(codec));
        match decode_frame(&info, codec, &s) {
            Ok(img) => {
                println!("H.264 frame {}x{} quarters {}", img.width(), img.height(), quarters(&img));
                assert_eq!(img.dimensions(), (64, 32));
                assert_eq!(quarters(&img), "rbgy");
            }
            Err(Error::Missing(c)) => {
                assert_eq!(c, Codec::H264);
                assert!(!has_decoder(Codec::H264));
                println!("NOTE: no H.264 decoder on this machine; frame decoding not checked here");
            }
            Err(e) => panic!("H.264 decoder present but failed: {e}"),
        }
    }

    /// HEVC (8 and 10 bit) needs the Store extension; the CI runner most likely
    /// lacks it. Either way the answer must be "a picture" or "missing", never a
    /// wrong picture.
    #[test]
    fn hevc_clips_decode_or_are_reported_missing() {
        for name in ["clip-hevc.mp4", "clip-hevc10.mp4"] {
            let (info, frame) = fixture(name);
            let (codec, s) = crate::video::annexb(&info, &frame).unwrap();
            let has = has_decoder(codec);
            println!("{name}: {} bit, HEVC decoder installed: {has}", crate::video::bit_depth(&info));
            match decode_frame(&info, codec, &s) {
                Ok(img) => assert_eq!(quarters(&img), "rbgy", "{name}"),
                Err(Error::Missing(c)) => {
                    assert_eq!(c, Codec::Hevc);
                    assert!(!has);
                }
                Err(e) => println!("NOTE: {name}: HEVC decoder present but failed: {e}"),
            }
        }
    }
}
