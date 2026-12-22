//! Windows: the first key frame of a video, decoded with Media Foundation's video
//! decoders (H.264 is built into Windows; HEVC needs Microsoft's "HEVC Video
//! Extensions"). Only the one frame already read into memory is decoded; the
//! video file itself is never opened here, and Explorer's thumbnails (which can
//! write `Thumbs.db` next to the photos) are not used.

use crate::video::{Codec, VideoInfo};
use image::RgbImage;
use std::mem::ManuallyDrop;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

/// Largest frame decoded (8K). The decoder holds the whole picture.
const MAX_PIXELS: u64 = 8192 * 4352;
/// How long a "which decoders are installed" answer is trusted, so a codec
/// installed while the app runs is noticed without asking for every video.
const DECODERS_TTL: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum Error {
    /// No decoder for this codec is installed (or none would start).
    Missing(Codec),
    /// The decoder ran but gave no picture, or the data is not what we expect.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Missing(c) => write!(f, "no {c:?} decoder installed"),
            Error::Failed(s) => write!(f, "{s}"),
        }
    }
}

fn failed(what: &str) -> impl Fn(windows::core::Error) -> Error + '_ {
    move |e| {
        Error::Failed(format!(
            "{what}: 0x{:08X} {}",
            e.code().0 as u32,
            e.message()
        ))
    }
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
            unsafe { MFStartup(0x0002_0070, MFSTARTUP_LITE) }
                .map_err(|e| format!("MFStartup: 0x{:08X}", e.code().0 as u32))
        })
        .clone()
        .map_err(Error::Failed)
}

/// The installed decoders for `codec`, best first (synchronous, in-process ones).
fn decoders(codec: Codec) -> Result<Vec<IMFActivate>, Error> {
    startup()?;
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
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
        .map_err(failed("MFTEnumEx"))?;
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

/// Is a decoder for `codec` installed? Asked again at most every `DECODERS_TTL`.
pub fn has_decoder(codec: Codec) -> bool {
    static SEEN: Mutex<[Option<(Instant, bool)>; 2]> = Mutex::new([None, None]);
    let i = codec as usize;
    if let Some((t, ok)) = SEEN.lock().unwrap()[i] {
        if t.elapsed() < DECODERS_TTL {
            return ok;
        }
    }
    let ok = decoders(codec).is_ok_and(|d| !d.is_empty());
    SEEN.lock().unwrap()[i] = Some((Instant::now(), ok));
    ok
}

/// Decodes one key frame (Annex B, parameter sets first; see `video::annexb`) into
/// RGB, cropped to the track's picture size, turned as the decoder gives it (the
/// caller applies the track's rotation and mirroring).
pub fn decode_frame(info: &VideoInfo, codec: Codec, annexb: &[u8]) -> Result<RgbImage, Error> {
    let (w, h) = (info.width as u32, info.height as u32);
    if w == 0 || h == 0 || w as u64 * h as u64 > MAX_PIXELS {
        return Err(Error::Failed(format!("frame size {w}x{h} not decoded")));
    }
    let list = decoders(codec)?;
    if list.is_empty() {
        return Err(Error::Missing(codec));
    }
    let mut last = Error::Missing(codec);
    for a in list {
        let mft: IMFTransform = match unsafe { a.ActivateObject() } {
            Ok(m) => m,
            Err(e) => {
                last = failed("ActivateObject")(e);
                continue;
            }
        };
        let r = run(&mft, codec, w, h, annexb);
        unsafe {
            let _ = a.ShutdownObject();
        }
        match r {
            Ok(img) => return Ok(img),
            Err(e) => {
                log::debug!("video decoder failed: {e}");
                last = e;
            }
        }
    }
    Err(last)
}

fn run(mft: &IMFTransform, codec: Codec, w: u32, h: u32, annexb: &[u8]) -> Result<RgbImage, Error> {
    unsafe {
        let t = MFCreateMediaType().map_err(failed("MFCreateMediaType"))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(failed("input type"))?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))
            .map_err(failed("input type"))?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)
            .map_err(failed("input type"))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(failed("input type"))?;
        mft.SetInputType(0, &t, 0).map_err(failed("SetInputType"))?;
        set_nv12_output(mft)?;

        let buf =
            MFCreateMemoryBuffer(annexb.len() as u32).map_err(failed("MFCreateMemoryBuffer"))?;
        let mut p = std::ptr::null_mut();
        buf.Lock(&mut p, None, None).map_err(failed("Lock"))?;
        std::ptr::copy_nonoverlapping(annexb.as_ptr(), p, annexb.len());
        buf.Unlock().map_err(failed("Unlock"))?;
        buf.SetCurrentLength(annexb.len() as u32)
            .map_err(failed("SetCurrentLength"))?;
        let sample = MFCreateSample().map_err(failed("MFCreateSample"))?;
        sample.AddBuffer(&buf).map_err(failed("AddBuffer"))?;
        sample.SetSampleTime(0).map_err(failed("SetSampleTime"))?;
        sample
            .SetSampleDuration(333_333)
            .map_err(failed("SetSampleDuration"))?;
        let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);

        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
            .map_err(failed("BEGIN_STREAMING"))?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .map_err(failed("START_OF_STREAM"))?;
        mft.ProcessInput(0, &sample, 0)
            .map_err(failed("ProcessInput"))?;
        // One frame only: tell the decoder there is no more, so it gives it out.
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)
            .map_err(failed("END_OF_STREAM"))?;
        mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
            .map_err(failed("DRAIN"))?;

        // A format change (the real size, e.g. 1088 lines for 1080) comes first.
        for _ in 0..4 {
            let info = mft
                .GetOutputStreamInfo(0)
                .map_err(failed("GetOutputStreamInfo"))?;
            let provides = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32
                != 0;
            let out_sample = if provides {
                None
            } else {
                let s = MFCreateSample().map_err(failed("MFCreateSample"))?;
                let b = MFCreateMemoryBuffer(info.cbSize.max(1))
                    .map_err(failed("MFCreateMemoryBuffer"))?;
                s.AddBuffer(&b).map_err(failed("AddBuffer"))?;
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
                    let got = got.ok_or_else(|| Error::Failed("no output sample".into()))?;
                    return to_rgb(mft, &got, w, h);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => set_nv12_output(mft)?,
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Err(Error::Failed(
                        "the decoder gave no picture for the key frame".into(),
                    ))
                }
                Err(e) => return Err(failed("ProcessOutput")(e)),
            }
        }
        Err(Error::Failed(
            "the decoder kept changing its output format".into(),
        ))
    }
}

/// Picks NV12 among the decoder's output formats.
unsafe fn set_nv12_output(mft: &IMFTransform) -> Result<(), Error> {
    for i in 0.. {
        let t = match mft.GetOutputAvailableType(0, i) {
            Ok(t) => t,
            Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
            Err(e) => return Err(failed("GetOutputAvailableType")(e)),
        };
        if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
            return mft.SetOutputType(0, &t, 0).map_err(failed("SetOutputType"));
        }
    }
    Err(Error::Failed("the decoder offers no NV12 output".into()))
}

unsafe fn to_rgb(
    mft: &IMFTransform,
    sample: &IMFSample,
    w: u32,
    h: u32,
) -> Result<RgbImage, Error> {
    let t = mft
        .GetOutputCurrentType(0)
        .map_err(failed("GetOutputCurrentType"))?;
    let size = t
        .GetUINT64(&MF_MT_FRAME_SIZE)
        .map_err(failed("frame size"))?;
    let (fw, fh) = ((size >> 32) as u32, size as u32);
    let buf = sample
        .ConvertToContiguousBuffer()
        .map_err(failed("ConvertToContiguousBuffer"))?;
    // Prefer the 2D view: it knows the real line pitch.
    if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
        let mut scan0 = std::ptr::null_mut();
        let mut pitch = 0i32;
        b2.Lock2D(&mut scan0, &mut pitch)
            .map_err(failed("Lock2D"))?;
        let r = if pitch > 0 {
            let len = pitch as usize * fh as usize * 3 / 2;
            nv12_to_rgb(
                std::slice::from_raw_parts(scan0, len),
                pitch as usize,
                fw,
                fh,
                w,
                h,
            )
        } else {
            Err(Error::Failed(format!("unexpected pitch {pitch}")))
        };
        let _ = b2.Unlock2D();
        return r;
    }
    let mut p = std::ptr::null_mut();
    let mut len = 0u32;
    buf.Lock(&mut p, None, Some(&mut len))
        .map_err(failed("Lock"))?;
    let r = nv12_to_rgb(
        std::slice::from_raw_parts(p, len as usize),
        fw as usize,
        fw,
        fh,
        w,
        h,
    );
    let _ = buf.Unlock();
    r
}

/// NV12 (`fw`×`fh` lines, `pitch` bytes per line, then half-size interleaved U/V)
/// to RGB, cropped to `w`×`h`.
pub(crate) fn nv12_to_rgb(
    data: &[u8],
    pitch: usize,
    fw: u32,
    fh: u32,
    w: u32,
    h: u32,
) -> Result<RgbImage, Error> {
    crate::video::nv12_to_rgb(data, pitch, fw, fh, w, h)
        .ok_or_else(|| Error::Failed("NV12 buffer too small".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::tests::fixture;

    /// The colours of the four quarters, as "r", "b", "g", "y".
    fn quarters(img: &RgbImage) -> String {
        let (w, h) = img.dimensions();
        [
            (w / 4, h / 4),
            (w * 3 / 4, h / 4),
            (w / 4, h * 3 / 4),
            (w * 3 / 4, h * 3 / 4),
        ]
        .iter()
        .map(|&(x, y)| {
            let p = img.get_pixel(x, y).0;
            match p {
                [r, g, b] if r > 180 && g > 180 && b < 120 => 'y',
                [r, g, b] if r > 180 && g < 120 && b < 120 => 'r',
                [r, g, b] if b > 180 && r < 120 && g < 140 => 'b',
                [r, g, b] if g > 140 && r < 120 && b < 120 => 'g',
                _ => '?',
            }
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
                println!(
                    "H.264 frame {}x{} quarters {}",
                    img.width(),
                    img.height(),
                    quarters(&img)
                );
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

    /// HEVC needs the Store extension; the CI runner most likely lacks it. Either
    /// way the answer must be "a picture" or "missing", never a wrong picture.
    #[test]
    fn hevc_clip_decodes_or_is_reported_missing() {
        let (info, frame) = fixture("clip-hevc.mp4");
        let (codec, s) = crate::video::annexb(&info, &frame).unwrap();
        let has = has_decoder(codec);
        println!("HEVC decoder installed: {has}");
        match decode_frame(&info, codec, &s) {
            Ok(img) => assert_eq!(quarters(&img), "rbgy"),
            Err(Error::Missing(c)) => {
                assert_eq!(c, Codec::Hevc);
                assert!(!has);
            }
            Err(e) => println!("NOTE: HEVC decoder present but failed: {e}"),
        }
    }
}
