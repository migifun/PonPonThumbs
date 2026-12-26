//! Read-only benchmark: lists a folder and makes thumbnails for every image,
//! WITHOUT touching the cache. Nothing is written anywhere.
//!
//!   cargo run --release --example bench -- <folder> [threads] [--full] [--dates]
//!
//! `--dates`: instead, only look up capture times (as done for thumbnails made
//! before times were kept) and report how much that reads.
use app_lib::{listing, reader::Source, thumb};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&args[1]);
    let threads: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
    if let Ok(h) = std::env::var("HEAD_KB") { thumb::HEAD.store(h.parse::<usize>().unwrap() * 1024, Ordering::Relaxed); }
    let force_full = args.iter().any(|a| a == "--full");
    let dates_only = args.iter().any(|a| a == "--dates");
    let dated = Arc::new(AtomicUsize::new(0));

    let t = Instant::now();
    let l = listing::list_dir(&dir).unwrap();
    println!("listing: {} dirs, {} images in {:?} (network: {})", l.dirs.len(), l.files.len(), t.elapsed(), listing::is_network_path(&dir));

    let files = Arc::new(l.files);
    let next = Arc::new(AtomicUsize::new(0));
    let stats = Arc::new(Mutex::new((HashMap::<String, (usize, u64, f64)>::new(), 0u64, 0u64)));
    let t = Instant::now();
    let hs: Vec<_> = (0..threads).map(|_| {
        let (files, next, stats, dir, dated) = (files.clone(), next.clone(), stats.clone(), dir.clone(), dated.clone());
        std::thread::spawn(move || loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(f) = files.get(i) else { break };
            let kind = listing::image_kind(&f.name).unwrap();
            let t0 = Instant::now();
            let cancel = Arc::new(AtomicBool::new(false));
            let mut src = Source::open(&dir.join(&f.name), cancel.clone()).unwrap();
            if dates_only {
                let t = thumb::taken_only(&mut src, kind).unwrap_or_default();
                if !t.is_empty() { dated.fetch_add(1, Ordering::Relaxed); }
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                let mut st = stats.lock().unwrap();
                let e = st.0.entry(format!("{kind:?} dates")).or_default();
                e.0 += 1; e.1 += src.bytes_read; e.2 += dt;
                st.1 += src.bytes_read; st.2 += src.size;
                continue;
            }
            let mut r = None;
            if !force_full && thumb::has_fast_path(kind) {
                r = thumb::fast(&mut src, kind).unwrap_or(None);
            }
            let fast_bytes = src.bytes_read;
            let r = match r {
                Some(t) => Ok(t),
                None => { let mut s2 = Source::open(&dir.join(&f.name), cancel).unwrap(); let r = thumb::full(&mut s2, kind); src.bytes_read += s2.bytes_read; r }
            };
            if r.as_ref().is_ok_and(|t| t.taken.as_deref().is_some_and(|d| !d.is_empty())) { dated.fetch_add(1, Ordering::Relaxed); }
            if std::env::var("VERBOSE").is_ok() { if let Ok(t) = &r { eprintln!("{} {} {}x{} read={}", f.name, t.method, t.w, t.h, src.bytes_read); } }
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            let mut st = stats.lock().unwrap();
            let key = match &r { Ok(t) => format!("{} ({}x{})", t.method, t.w.max(t.h), t.w.min(t.h)), Err(e) => { eprintln!("ERR {}: {e}", f.name); format!("ERR {e}") } };
            let key = format!("{kind:?} {key}");
            let e = st.0.entry(key).or_default();
            e.0 += 1; e.1 += src.bytes_read; e.2 += dt;
            st.1 += src.bytes_read; st.2 += src.size;
            if let Ok(t) = &r { if i < 3 || std::env::var("DUMP").is_ok() { if let Ok(d) = std::env::var("DUMP") { std::fs::write(format!("{d}/{i}.jpg"), &t.jpeg).ok(); } } }
            let _ = fast_bytes;
        })
    }).collect();
    for h in hs { h.join().unwrap(); }
    let el = t.elapsed();
    let st = stats.lock().unwrap();
    for (k, (n, b, ms)) in st.0.iter() {
        println!("  {k}: {n} files, avg read {:.1} KB, avg {:.1} ms/file", *b as f64 / *n as f64 / 1024.0, ms / *n as f64);
    }
    println!("capture times found: {}", dated.load(Ordering::Relaxed));
    println!("thumbs: {} in {:?} with {threads} threads; read {:.1} MB of {:.1} MB ({:.2}%)", files.len(), el, st.1 as f64 / 1e6, st.2 as f64 / 1e6, st.1 as f64 * 100.0 / st.2.max(1) as f64);
}
