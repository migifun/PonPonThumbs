//! Read-only: times the different ways of listing a folder.
//!   cargo run --release --example listbench -- <folder> <mode>
//! mode: names | fast | bulk | stat | statfs
//! `PV_SIMULATE_STAT_MS=40` simulates a server that needs 40 ms per file for sizes/times.
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&a[1]);
    let mode = a.get(2).map(String::as_str).unwrap_or("bulk");
    let t = Instant::now();
    match mode {
        "names" => {
            let n = std::fs::read_dir(&dir).unwrap().count();
            println!("names: {n} entries in {:?}", t.elapsed());
        }
        "types" => {
            // names + d_type (no stat), as the fast listing will do
            let mut dirs = 0;
            let mut unknown = 0;
            let mut n = 0;
            for e in std::fs::read_dir(&dir).unwrap() {
                let e = e.unwrap();
                n += 1;
                match e.file_type() {
                    Ok(t) if t.is_dir() => dirs += 1,
                    Ok(_) => {}
                    Err(_) => unknown += 1,
                }
            }
            println!(
                "names+type: {n} entries, {dirs} dirs, {unknown} unknown in {:?}",
                t.elapsed()
            );
        }
        "fast" => {
            let t = Instant::now();
            let l = app_lib::listing::list_names_cancellable(
                std::path::Path::new(&a[1]),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            println!(
                "names-only listing: {} dirs {} images in {:?}",
                l.dirs.len(),
                l.files.len(),
                t.elapsed()
            );
        }
        "bulk" => {
            let l = app_lib::listing::list_dir(&dir).unwrap();
            println!(
                "bulk: {} dirs {} images in {:?}",
                l.dirs.len(),
                l.files.len(),
                t.elapsed()
            );
        }
        "stat" => {
            let mut n = 0;
            let mut first = None;
            for e in std::fs::read_dir(&dir).unwrap() {
                let e = e.unwrap();
                let _ = std::fs::metadata(e.path());
                n += 1;
                if first.is_none() {
                    first = Some(t.elapsed());
                }
            }
            println!(
                "names+stat each: {n} in {:?} (first after {:?})",
                t.elapsed(),
                first
            );
        }
        "openstat" => {
            // open (read-only) + fstat of the first 20 files, one by one
            let names: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .take(20)
                .collect();
            let t0 = Instant::now();
            for e in &names {
                let t = Instant::now();
                let f = std::fs::File::open(e.path()).unwrap();
                let m = f.metadata().unwrap();
                println!(
                    "  {:?}: open+fstat {:?} size {}",
                    e.file_name(),
                    t.elapsed(),
                    m.len()
                );
            }
            println!("openstat: {} files in {:?}", names.len(), t0.elapsed());
        }
        "statfs" => {
            let net = app_lib::listing::is_network_path(&dir);
            println!("statfs: network={net} in {:?}", t.elapsed());
        }
        _ => panic!("mode"),
    }
}
