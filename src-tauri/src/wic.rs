//! Windows Imaging Component (WIC): decodes images with the codecs installed in
//! Windows. HEIC needs two free/paid Microsoft Store extensions:
//! "HEIF Image Extensions" (the container) and "HEVC Video Extensions" (the pixels).
//!
//! Whether they are there is found out once, by decoding a tiny built-in HEIC
//! (`probe`). Without them HEIC files are not read at all (no network traffic).
//! Only decodes bytes already in memory; never touches the photo files.

use image::RgbImage;
use std::cell::OnceCell;
use std::sync::OnceLock;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::Foundation::WINCODEC_ERR_COMPONENTNOTFOUND;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::core::Interface;

/// Single-image HEVC HEIC, 64×32: red / blue on top, green / yellow below (made with `sips`).
const PROBE_HEIC: &[u8] = include_bytes!("../assets/probe.heic");

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HeicSupport {
    Ok,
    /// No HEIF decoder: "HEIF Image Extensions" (and probably HEVC too) missing.
    MissingHeif,
    /// The HEIF decoder is there but cannot decode HEVC: "HEVC Video Extensions" missing.
    MissingHevc,
    /// WIC itself did not work (should not happen on Windows 10/11).
    Failed,
}

#[derive(Debug)]
pub struct Probe {
    pub support: HeicSupport,
    /// The decoder applies `irot`/`imir` itself (seen on the probe: taller than wide).
    pub applies_transforms: bool,
}

static PROBE: OnceLock<Probe> = OnceLock::new();

/// The result of the one-time check. The first call runs it (tens of ms); the app
/// starts it in the background at launch so listings rarely wait for it.
pub fn probe() -> &'static Probe {
    PROBE.get_or_init(|| {
        let t = std::time::Instant::now();
        let p = run_probe(PROBE_HEIC);
        log::info!("HEIC support: {:?} ({} ms)", p, t.elapsed().as_millis());
        p
    })
}

pub fn heic_supported() -> bool {
    probe().support == HeicSupport::Ok
}

fn run_probe(plain: &[u8]) -> Probe {
    let Some(file) = crate::heif::with_transforms(plain, &[crate::heif::Transform::Rotate(1)]) else {
        return Probe { support: HeicSupport::Failed, applies_transforms: false };
    };
    match decode(&file, 256) {
        Ok(img) => Probe { support: HeicSupport::Ok, applies_transforms: img.height() > img.width() },
        Err(e) => Probe { support: e.support(), applies_transforms: false },
    }
}

#[derive(Debug)]
pub enum Stage {
    Init,
    /// No decoder for this format.
    NoDecoder,
    /// Creating the decoder failed for another reason.
    Decoder,
    /// The decoder exists but could not produce pixels (e.g. codec missing).
    Pixels,
}

#[derive(Debug)]
pub struct Error {
    pub stage: Stage,
    pub hr: windows::core::Error,
}

impl Error {
    fn support(&self) -> HeicSupport {
        match self.stage {
            Stage::Init => HeicSupport::Failed,
            Stage::NoDecoder => HeicSupport::MissingHeif,
            Stage::Decoder | Stage::Pixels => HeicSupport::MissingHevc,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WIC {:?}: {}", self.stage, self.hr)
    }
}

thread_local! {
    /// COM is set up once per thread (multithreaded apartment). If the thread already
    /// has another apartment (e.g. the UI thread), WIC works in that one too.
    static FACTORY: OnceCell<Option<IWICImagingFactory>> = const { OnceCell::new() };
}

fn factory() -> Result<IWICImagingFactory, Error> {
    FACTORY.with(|f| {
        f.get_or_init(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
        })
        .clone()
        .ok_or_else(|| Error { stage: Stage::Init, hr: windows::core::Error::from_win32() })
    })
}

/// Decodes the first frame of an image file in memory, scaled down (never up) so the
/// longest side is at most `max`. Pixels are returned as stored: no rotation applied
/// by us (the decoder may apply the file's own, see `Probe::applies_transforms`).
pub fn decode(data: &[u8], max: u32) -> Result<RgbImage, Error> {
    let f = factory()?;
    let err = |stage| move |hr| Error { stage, hr };
    unsafe {
        let stream = f.CreateStream().map_err(err(Stage::Init))?;
        stream.InitializeFromMemory(data).map_err(err(Stage::Init))?;
        let decoder = f
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|hr| {
                let stage = if hr.code() == WINCODEC_ERR_COMPONENTNOTFOUND { Stage::NoDecoder } else { Stage::Decoder };
                Error { stage, hr }
            })?;
        let frame = decoder.GetFrame(0).map_err(err(Stage::Pixels))?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).map_err(err(Stage::Pixels))?;
        if w == 0 || h == 0 {
            return Err(Error { stage: Stage::Pixels, hr: windows::core::Error::empty() });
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
        conv.Initialize(
            &source,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .map_err(err(Stage::Pixels))?;
        let stride = nw * 3;
        let mut buf = vec![0u8; stride as usize * nh as usize];
        conv.CopyPixels(std::ptr::null(), stride, &mut buf).map_err(err(Stage::Pixels))?;
        RgbImage::from_raw(nw, nh, buf).ok_or(Error { stage: Stage::Pixels, hr: windows::core::Error::empty() })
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
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(w, h, |x, _| if x < w / 2 { image::Rgb([230, 40, 40]) } else { image::Rgb([40, 60, 230]) });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn reddish(p: &image::Rgb<u8>) -> bool {
        p[0] > 150 && p[2] < 120
    }
    fn bluish(p: &image::Rgb<u8>) -> bool {
        p[2] > 150 && p[0] < 120
    }

    /// The whole WIC path (stream, decoder, scaler, converter, copy) with a codec
    /// every Windows has.
    #[test]
    fn decodes_and_scales_png() {
        let img = decode(&png(640, 320), 256).expect("WIC decodes PNG");
        assert_eq!(img.dimensions(), (256, 128));
        assert!(reddish(img.get_pixel(10, 64)), "{:?}", img.get_pixel(10, 64));
        assert!(bluish(img.get_pixel(245, 64)), "{:?}", img.get_pixel(245, 64));
        // Small images are not enlarged.
        assert_eq!(decode(&png(40, 20), 256).unwrap().dimensions(), (40, 20));
    }

    #[test]
    fn garbage_is_an_error_not_a_crash() {
        let e = decode(b"not an image at all", 256).unwrap_err();
        assert!(matches!(e.stage, Stage::NoDecoder | Stage::Decoder), "{e}");
        assert!(decode(&[], 256).is_err());
        // A HEIC cut in half.
        assert!(decode(&PROBE_HEIC[..PROBE_HEIC.len() / 2], 256).is_err());
    }

    #[test]
    fn probe_reports_the_machine() {
        let p = probe();
        eprintln!("HEIC on this machine: {p:?}");
        assert_ne!(p.support, HeicSupport::Failed, "WIC itself must work");
        assert_eq!(heic_supported(), p.support == HeicSupport::Ok);
        if p.support == HeicSupport::Ok {
            // With the extensions: the plain probe decodes as 64×32, red top-left, blue top-right.
            let img = decode(PROBE_HEIC, 256).unwrap();
            assert_eq!(img.dimensions(), (64, 32));
            assert!(reddish(img.get_pixel(5, 5)) && bluish(img.get_pixel(58, 5)));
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
