//! Read-only: how many bytes does a video still need?
//! `cargo run --release --example videoprobe -- <video files...>`
//! Thumbnails go to /tmp/pv-video-<n>.jpg (never next to the videos).
use app_lib::reader::Source;
use app_lib::video;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    for (n, p) in std::env::args().skip(1).enumerate() {
        let t = Instant::now();
        let mut src = Source::open(std::path::Path::new(&p), Arc::new(AtomicBool::new(false))).unwrap();
        let info = video::probe(&mut src).unwrap();
        let index_bytes = src.bytes_read;
        let Some(info) = info else {
            println!("{p}: no index found ({index_bytes} B read)");
            continue;
        };
        let frame = video::read_keyframe(&mut src, &info).unwrap();
        let mut out = String::new();
        if let Some(f) = &frame {
            if let Some(heic) = video::frame_as_heic(&info, f) {
                #[cfg(target_os = "macos")]
                match app_lib::imageio::decode_thumbnail(&heic, 256) {
                    Ok(img) => {
                        let path = format!("/tmp/pv-video-{n}.jpg");
                        img.save(&path).ok();
                        out = format!("thumb {}x{} -> {path}", img.width(), img.height());
                    }
                    Err(e) => out = format!("decode failed: {e}"),
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = (n, &heic);
                    out = "key frame found (decoding it is macOS-only for now)".into();
                }
            } else {
                out = "no decodable frame (codec not supported)".into();
            }
        }
        println!(
            "{p}: {} {}x{} rot{}{} {:.1}s size={} KB | index read {} KB, total read {} KB in {:?} | kf={:?} | {out}",
            String::from_utf8_lossy(&info.codec),
            info.width,
            info.height,
            info.rotation,
            if info.mirror { " mirrored" } else { "" },
            info.duration_ms as f64 / 1000.0,
            src.size / 1024,
            index_bytes / 1024,
            src.bytes_read / 1024,
            t.elapsed(),
            info.keyframe,
        );
    }
}
