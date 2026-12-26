//! Read-only: how many bytes does a video still need?
//! `cargo run --release --example videoprobe -- <video files...>`
//! Thumbnails go to the temp folder, pv-video-<n>.jpg (never next to the videos).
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
        // The same path as the app's thumbnails.
        let mut src2 = Source::open(std::path::Path::new(&p), Arc::new(AtomicBool::new(false))).unwrap();
        let out = match app_lib::thumb::video(&mut src2) {
            Ok((Some(t), _)) => {
                let path = std::env::temp_dir().join(format!("pv-video-{n}.jpg"));
                std::fs::write(&path, &t.jpeg).ok();
                format!("thumb -> {}", path.display())
            }
            Ok((None, meta)) => format!("no frame (key frame read: {}, version {})", frame.is_some(), meta.fver),
            Err(e) => format!("failed: {e}"),
        };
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
