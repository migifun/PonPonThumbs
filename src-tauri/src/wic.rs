//! Windows Imaging Component (WIC): decodes images with the codecs installed in
//! Windows. HEIC needs two Microsoft Store extensions: "HEIF Image Extensions"
//! (the container) and "HEVC Video Extensions" (the pixels).
//!
//! Whether they work is found out once, in the background at launch, by decoding a
//! tiny built-in HEIC (`start` / `result` / `wait`). Without them HEIC files are not
//! read at all (no network traffic). Listings never wait for this check.
//! Only decodes bytes already in memory; never touches the photo files.

use crate::heif::Transform;
use image::RgbImage;
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::{Interface, HRESULT};
use windows::Win32::Foundation::{
    WINCODEC_ERR_BADHEADER, WINCODEC_ERR_BADIMAGE, WINCODEC_ERR_BADMETADATAHEADER, WINCODEC_ERR_BADSTREAMDATA,
    WINCODEC_ERR_COMPONENTINITIALIZEFAILURE, WINCODEC_ERR_COMPONENTNOTFOUND, WINCODEC_ERR_FRAMEMISSING, WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    WINCODEC_ERR_STREAMNOTAVAILABLE, WINCODEC_ERR_STREAMREAD, WINCODEC_ERR_UNEXPECTEDSIZE,
    WINCODEC_ERR_UNKNOWNIMAGEFORMAT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

/// Single-image HEVC HEIC, 64×32: red / blue on top, green / yellow below (made with `sips`).
const PROBE_HEIC: &[u8] = include_bytes!("../assets/probe.heic");
/// "No suitable transform was found to encode or decode the content" (Media
/// Foundation): what Windows reports when the HEVC decoder is not installed.
const MF_E_TOPO_CODEC_NOT_FOUND: HRESULT = HRESULT(0xC00D5212_u32 as i32);
/// After this, a check that has not finished counts as "HEIC does not work".
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeicSupport {
    Ok,
    /// No decoder recognises HEIF: "HEIF Image Extensions" missing.
    MissingHeif,
    /// The HEIF decoder is there but reports the HEVC codec missing.
    MissingHevc,
    /// Creating the decoder failed to initialise (0x88982F8B): most likely the HEIF
    /// extension (or HEVC under it) is missing, but the code does not say which.
    MaybeMissing,
    /// The decoder was created but getting the pixels failed to initialise
    /// (0x88982F8B): perhaps the HEVC extension is missing.
    MaybeHevc,
    /// Anything else (or the check did not finish in time): see `Probe::detail`.
    Failed,
}

#[derive(Debug)]
pub struct Probe {
    pub support: HeicSupport,
    /// The decoder turns the picture by the file's `irot` itself.
    pub applies_rotation: bool,
    /// The decoder flips the picture by the file's `imir` itself.
    pub applies_mirror: bool,
    /// What happened, with the error code if any (shown in the log).
    pub detail: String,
    /// The error code of the failed check, if any (shown in the notice).
    pub code: Option<u32>,
}

static PROBE: OnceLock<Probe> = OnceLock::new();
static STARTED: OnceLock<Instant> = OnceLock::new();
static ON_SETTLED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Starts the check in the background (once).
pub fn start() {
    STARTED.get_or_init(|| {
        std::thread::spawn(|| {
            PROBE.get_or_init(|| {
                let t = Instant::now();
                let p = run_probe(PROBE_HEIC);
                log::info!("HEIC support: {p:?} ({} ms)", t.elapsed().as_millis());
                p
            });
            settled_now();
        });
        // A check that hangs settles by timing out: say so then too.
        std::thread::spawn(|| {
            std::thread::sleep(PROBE_TIMEOUT + Duration::from_millis(10));
            settled_now();
        });
        Instant::now()
    });
}

fn settled_now() {
    if let Some(f) = ON_SETTLED.get() {
        f();
    }
}

/// `f` runs when the check has finished or timed out (at once if it already has;
/// it may run more than once), so HEIC jobs waiting for it start without delay.
/// Only the first call registers.
pub fn on_settled(f: impl Fn() + Send + Sync + 'static) {
    if ON_SETTLED.set(Box::new(f)).is_ok() && settled() {
        settled_now();
    }
}

/// The result if the check has finished.
pub fn result() -> Option<&'static Probe> {
    PROBE.get()
}

fn timed_out() -> bool {
    STARTED.get().is_some_and(|t| t.elapsed() > PROBE_TIMEOUT)
}

/// Waits for the check, at most until `PROBE_TIMEOUT` after it started.
/// `None`: it did not finish in time. Only thumbnail jobs for HEIC files call this.
pub fn wait() -> Option<&'static Probe> {
    start();
    loop {
        if let Some(p) = PROBE.get() {
            return Some(p);
        }
        if timed_out() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// For decisions that must not wait (listings): while the check runs, HEIC files
/// count as supported (their jobs wait for it); after it, its result decides.
pub fn heic_supported() -> bool {
    match result() {
        Some(p) => p.support == HeicSupport::Ok,
        None => {
            start();
            !timed_out()
        }
    }
}

/// The check has finished or given up: HEIC jobs no longer need to wait.
pub fn settled() -> bool {
    PROBE.get().is_some() || timed_out()
}

/// For the UI notice: the support, a detail line and the error code.
pub fn support_for_ui() -> (HeicSupport, String, Option<u32>) {
    match wait() {
        Some(p) => (p.support, p.detail.clone(), p.code),
        None => (HeicSupport::Failed, format!("the HEIC check did not finish within {} s", PROBE_TIMEOUT.as_secs()), None),
    }
}

fn run_probe(plain: &[u8]) -> Probe {
    let failed =
        |detail: String| Probe { support: HeicSupport::Failed, applies_rotation: false, applies_mirror: false, detail, code: None };
    // Mirrored left-right, then a quarter turn counter-clockwise: each combination of
    // "the decoder applies it or not" gives a different picture.
    let steps = [Transform::Mirror(1), Transform::Rotate(1)];
    let Some(file) = crate::heif::with_transforms(plain, &steps) else {
        return failed("built-in sample not readable".into());
    };
    match decode(&file, 256, u64::MAX) {
        Ok(img) => {
            let seen = quadrants(&img);
            let (rot, mir) = match (seen.as_str(), img.width() < img.height()) {
                ("rgby", true) => (true, true),
                ("rbgy", false) => (false, false),
                ("byrg", true) => (true, false),
                ("bryg", false) => (false, true),
                _ => {
                    log::warn!("HEIC sample decoded as {seen} {:?}; assuming no orientation applied", img.dimensions());
                    (false, false)
                }
            };
            Probe {
                support: HeicSupport::Ok,
                applies_rotation: rot,
                applies_mirror: mir,
                detail: format!("decoded the sample as {seen} {}x{}", img.width(), img.height()),
                code: None,
            }
        }
        Err(e) => Probe {
            support: e.missing(),
            applies_rotation: false,
            applies_mirror: false,
            detail: e.to_string(),
            code: Some(e.code().0 as u32),
        },
    }
}

/// Colours of the four quadrant centres of the sample (TL, TR, BL, BR):
/// r(ed), b(lue), g(reen), y(ellow).
fn quadrants(img: &RgbImage) -> String {
    let (w, h) = img.dimensions();
    let refs = [('r', [230, 40, 40]), ('b', [40, 60, 230]), ('g', [40, 190, 60]), ('y', [240, 220, 40])];
    [(w / 4, h / 4), (3 * w / 4, h / 4), (w / 4, 3 * h / 4), (3 * w / 4, 3 * h / 4)]
        .iter()
        .map(|&(x, y)| {
            let p = img.get_pixel(x.min(w - 1), y.min(h - 1)).0.map(|c| c as i32);
            refs.iter()
                .min_by_key(|(_, c)| (p[0] - c[0]).pow(2) + (p[1] - c[1]).pow(2) + (p[2] - c[2]).pow(2))
                .unwrap()
                .0
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Setting up WIC.
    Init,
    /// Finding / creating a decoder for the data.
    Decoder,
    /// Getting the pixels out.
    Pixels,
    /// More pixels than allowed (checked before decoding).
    TooLarge,
}

#[derive(Debug)]
pub struct Error {
    pub stage: Stage,
    pub hr: windows::core::Error,
}

impl Error {
    fn code(&self) -> HRESULT {
        self.hr.code()
    }

    /// Which extension the error says is (or may be) missing; `Failed` when it does
    /// not say. Only used for the built-in sample, never for a photo's own failure.
    fn missing(&self) -> HeicSupport {
        let c = self.code();
        if c == WINCODEC_ERR_COMPONENTINITIALIZEFAILURE {
            return match self.stage {
                Stage::Decoder => HeicSupport::MaybeMissing,
                Stage::Pixels => HeicSupport::MaybeHevc,
                _ => HeicSupport::Failed,
            };
        }
        match self.stage {
            Stage::Decoder if c == WINCODEC_ERR_COMPONENTNOTFOUND || c == WINCODEC_ERR_UNKNOWNIMAGEFORMAT => {
                HeicSupport::MissingHeif
            }
            Stage::Pixels if c == WINCODEC_ERR_COMPONENTNOTFOUND || c == MF_E_TOPO_CODEC_NOT_FOUND => {
                HeicSupport::MissingHevc
            }
            _ => HeicSupport::Failed,
        }
    }

    /// The data itself is bad (or too big), as opposed to this computer's decoder
    /// missing or failing. Only such failures may be remembered for the file.
    pub fn is_bad_data(&self) -> bool {
        if self.stage == Stage::TooLarge {
            return true;
        }
        [
            WINCODEC_ERR_BADHEADER,
            WINCODEC_ERR_BADIMAGE,
            WINCODEC_ERR_BADMETADATAHEADER,
            WINCODEC_ERR_BADSTREAMDATA,
            WINCODEC_ERR_FRAMEMISSING,
            WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
            WINCODEC_ERR_STREAMNOTAVAILABLE,
            WINCODEC_ERR_STREAMREAD,
            WINCODEC_ERR_UNEXPECTEDSIZE,
        ]
        .contains(&self.code())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WIC {:?}: 0x{:08X} {}", self.stage, self.code().0 as u32, self.hr.message())
    }
}

thread_local! {
    static COM_READY: Cell<bool> = const { Cell::new(false) };
    static FACTORY: RefCell<Option<IWICImagingFactory>> = const { RefCell::new(None) };
}

/// COM on this thread (once). Multithreaded apartment. S_FALSE (already) or
/// RPC_E_CHANGED_MODE (the thread has another apartment, e.g. the UI thread) are
/// fine for WIC and Media Foundation.
pub(crate) fn com_init() {
    COM_READY.with(|ready| {
        if !ready.get() {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            ready.set(true);
        }
    });
}

/// This thread's WIC factory. A failure is returned with its own error code and is
/// not remembered: the next call tries again.
fn factory() -> Result<IWICImagingFactory, Error> {
    com_init();
    FACTORY.with(|f| {
        if let Some(x) = f.borrow().as_ref() {
            return Ok(x.clone());
        }
        let x: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|hr| Error { stage: Stage::Init, hr })?;
        *f.borrow_mut() = Some(x.clone());
        Ok(x)
    })
}

/// Decodes the first frame of an image file in memory, scaled down (never up) so the
/// longest side is at most `max`. Images with more than `max_pixels` pixels are
/// refused before decoding. Pixels are returned as the decoder gives them (it may or
/// may not apply the file's orientation, see `Probe`).
pub fn decode(data: &[u8], max: u32, max_pixels: u64) -> Result<RgbImage, Error> {
    let f = factory()?;
    let err = |stage| move |hr| Error { stage, hr };
    unsafe {
        let stream = f.CreateStream().map_err(err(Stage::Init))?;
        stream.InitializeFromMemory(data).map_err(err(Stage::Init))?;
        let decoder = f
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(err(Stage::Decoder))?;
        let frame = decoder.GetFrame(0).map_err(err(Stage::Pixels))?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).map_err(err(Stage::Pixels))?;
        if w == 0 || h == 0 {
            return Err(Error { stage: Stage::Pixels, hr: WINCODEC_ERR_BADIMAGE.into() });
        }
        if w as u64 * h as u64 > max_pixels {
            return Err(Error { stage: Stage::TooLarge, hr: WINCODEC_ERR_IMAGESIZEOUTOFRANGE.into() });
        }
        let (nw, nh) = fit(w, h, max);
        let source: IWICBitmapSource = if (nw, nh) == (w, h) {
            frame.cast().map_err(err(Stage::Pixels))?
        } else {
            let scaler = f.CreateBitmapScaler().map_err(err(Stage::Pixels))?;
            scaler.Initialize(&frame, nw, nh, WICBitmapInterpolationModeFant).map_err(err(Stage::Pixels))?;
            scaler.cast().map_err(err(Stage::Pixels))?
        };
        let conv = f.CreateFormatConverter().map_err(err(Stage::Pixels))?;
        conv.Initialize(&source, &GUID_WICPixelFormat24bppRGB, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .map_err(err(Stage::Pixels))?;
        let stride = nw * 3;
        let mut buf = vec![0u8; stride as usize * nh as usize];
        conv.CopyPixels(std::ptr::null(), stride, &mut buf).map_err(err(Stage::Pixels))?;
        RgbImage::from_raw(nw, nh, buf).ok_or(Error { stage: Stage::Pixels, hr: WINCODEC_ERR_BADIMAGE.into() })
    }
}

/// Size to decode at: longest side at most `max`, never enlarged, at least 1 px.
pub fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w <= max && h <= max {
        return (w, h);
    }
    if w >= h {
        (max, ((h as u64 * max as u64) / w as u64).max(1) as u32)
    } else {
        (((w as u64 * max as u64) / h as u64).max(1) as u32, max)
    }
}

#[cfg(test)]
mod tests {
    //! These run on the Windows CI runner. It has WIC but (normally) not the Store
    //! extensions, so the HEIC part checks whichever case the machine is in.
    //! Run with `--nocapture` to see what the machine reported.
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |x, y| {
            image::Rgb(match (x < w / 2, y < h / 2) {
                (true, true) => [230, 40, 40],
                (false, true) => [40, 60, 230],
                (true, false) => [40, 190, 60],
                (false, false) => [240, 220, 40],
            })
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// The whole WIC path (stream, decoder, scaler, converter, copy) with a codec
    /// every Windows has.
    #[test]
    fn decodes_and_scales_png() {
        let img = decode(&png(640, 320), 256, u64::MAX).expect("WIC decodes PNG");
        assert_eq!(img.dimensions(), (256, 128));
        assert_eq!(quadrants(&img), "rbgy");
        // Small images are not enlarged.
        assert_eq!(decode(&png(40, 20), 256, u64::MAX).unwrap().dimensions(), (40, 20));
    }

    #[test]
    fn too_many_pixels_is_refused_before_decoding() {
        let e = decode(&png(640, 320), 256, 640 * 320 - 1).unwrap_err();
        assert_eq!(e.stage, Stage::TooLarge);
        assert!(e.is_bad_data());
        assert!(decode(&png(640, 320), 256, 640 * 320).is_ok());
    }

    #[test]
    fn broken_data_is_an_error_not_a_crash() {
        for data in [&b"not an image at all"[..], &[], &PROBE_HEIC[..PROBE_HEIC.len() / 2]] {
            let e = decode(data, 256, u64::MAX).unwrap_err();
            eprintln!("{} bytes: {e} (bad data: {})", data.len(), e.is_bad_data());
        }
        // A PNG cut short is decoded as far as it goes (WIC fills the rest): no crash.
        let p = png(640, 320);
        match decode(&p[..p.len() / 2], 256, u64::MAX) {
            Ok(img) => eprintln!("cut PNG: decoded {:?}", img.dimensions()),
            Err(e) => eprintln!("cut PNG: {e} (bad data: {})", e.is_bad_data()),
        }
    }

    #[test]
    fn errors_name_the_missing_extension_only_when_they_say_so() {
        let e = |stage, hr: HRESULT| Error { stage, hr: hr.into() };
        assert_eq!(e(Stage::Decoder, WINCODEC_ERR_COMPONENTNOTFOUND).missing(), HeicSupport::MissingHeif);
        assert_eq!(e(Stage::Pixels, MF_E_TOPO_CODEC_NOT_FOUND).missing(), HeicSupport::MissingHevc);
        assert_eq!(e(Stage::Pixels, WINCODEC_ERR_COMPONENTNOTFOUND).missing(), HeicSupport::MissingHevc);
        // Anything else is not blamed on an extension.
        assert_eq!(e(Stage::Pixels, windows::Win32::Foundation::E_OUTOFMEMORY).missing(), HeicSupport::Failed);
        assert_eq!(e(Stage::Decoder, windows::Win32::Foundation::E_FAIL).missing(), HeicSupport::Failed);
        assert_eq!(e(Stage::Init, WINCODEC_ERR_COMPONENTNOTFOUND).missing(), HeicSupport::Failed);
        // "Initialisation failed" (what the Windows CI runner gives): a guess, by stage.
        assert_eq!(e(Stage::Decoder, WINCODEC_ERR_COMPONENTINITIALIZEFAILURE).missing(), HeicSupport::MaybeMissing);
        assert_eq!(e(Stage::Pixels, WINCODEC_ERR_COMPONENTINITIALIZEFAILURE).missing(), HeicSupport::MaybeHevc);
        assert!(!e(Stage::Decoder, WINCODEC_ERR_COMPONENTINITIALIZEFAILURE).is_bad_data());
        // A missing codec is not the file's fault.
        assert!(!e(Stage::Pixels, MF_E_TOPO_CODEC_NOT_FOUND).is_bad_data());
        assert!(e(Stage::Pixels, WINCODEC_ERR_BADSTREAMDATA).is_bad_data());
    }

    #[test]
    fn probe_reports_the_machine() {
        let p = wait().expect("the check finishes within the time limit");
        eprintln!("HEIC on this machine: {p:?}");
        assert_eq!(heic_supported(), p.support == HeicSupport::Ok);
        if p.support == HeicSupport::Ok {
            // With the extensions: the plain sample decodes as 64×32 in its own layout.
            let img = decode(PROBE_HEIC, 256, u64::MAX).unwrap();
            assert_eq!((quadrants(&img).as_str(), img.dimensions()), ("rbgy", (64, 32)));
        }
    }

    #[test]
    fn fit_keeps_aspect() {
        assert_eq!(fit(4032, 3024, 256), (256, 192));
        assert_eq!(fit(3024, 4032, 256), (192, 256));
        assert_eq!(fit(100, 50, 256), (100, 50));
        assert_eq!(fit(10000, 1, 256), (256, 1));
    }
}
