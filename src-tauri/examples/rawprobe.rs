//! Read-only: which pictures are embedded in RAW files, and how much of a file a
//! thumbnail and a large view read.
//! `cargo run --release --example rawprobe -- [--out <folder>] <RAW files...>`
//! With `--out`, the pictures made go to that folder.
use app_lib::{listing, raw, reader::Source, thumb};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.iter().position(|a| a == "--out").map(|i| args.drain(i..i + 2).nth(1).unwrap());
    let open = |p: &str| Source::open(std::path::Path::new(p), Arc::new(AtomicBool::new(false))).unwrap();
    for p in &args {
        let name = p.rsplit(['/', '\\']).next().unwrap();
        if listing::image_kind(name) != Some(listing::Kind::Raw) {
            println!("{name}: not a RAW file");
            continue;
        }
        let mut src = open(p);
        let size = src.size;
        match raw::info(&mut src).unwrap() {
            Some(mut i) => {
                for p in &mut i.pics {
                    if !raw::check(&mut src, p).unwrap() {
                        p.w = 0;
                    }
                }
                let pics: Vec<_> = i.pics.iter().map(|p| format!("{}x{} {:?} {}K@{}K", p.w, p.h, p.form, p.len / 1024, p.off / 1024)).collect();
                println!("{name}: {} MB, orientation {:?}, taken {:?}, size {:?}, [{}]", size >> 20, i.orientation, i.taken, i.dims, pics.join(", "));
            }
            None => println!("{name}: {} MB, not understood", size >> 20),
        }
        let mut src = open(p);
        let t = Instant::now();
        let r = match thumb::fast(&mut src, listing::Kind::Raw) {
            Ok(None) => thumb::full(&mut src, listing::Kind::Raw),
            Ok(Some(t)) => Ok(t),
            Err(e) => Err(e),
        };
        match r {
            Ok(x) => {
                println!("   thumbnail {}x{} {} taken {:?}: {} KB read, {:?}", x.w, x.h, x.method, x.taken, src.bytes_read / 1024, t.elapsed());
                if let Some(d) = &out {
                    std::fs::write(format!("{d}/{name}.thumb.jpg"), &x.jpeg).unwrap();
                }
            }
            Err(e) => println!("   no thumbnail: {e} ({} KB read)", src.bytes_read / 1024),
        }
        for max in [512, 3072] {
            let mut src = open(p);
            let t = Instant::now();
            match thumb::view(&mut src, listing::Kind::Raw, max) {
                Ok(x) => {
                    println!("   view {max}: {}x{}, {} KB read, {:?}", x.width(), x.height(), src.bytes_read / 1024, t.elapsed());
                    if let Some(d) = &out {
                        std::fs::write(format!("{d}/{name}.{max}.jpg"), thumb::encode_view(&x)).unwrap();
                    }
                }
                Err(e) => println!("   no view {max}: {e}"),
            }
        }
    }
}
