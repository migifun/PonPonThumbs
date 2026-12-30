//! Pictures for viewing (`view://`): the preview ("p"), the large view ("v") and the
//! photos next to the one shown, read ahead ("n").
//!
//! - Per channel, one request is alive: a newer one cancels the older one's read.
//!   Asking for the large view also cancels the preview (the same file would
//!   otherwise be read twice). The UI cancels a channel when its picture is no
//!   longer wanted (folder changed, large view closed, selection cleared).
//! - Reading ahead gives way: any other request stops it.
//! - The files read last are kept for a while (`Recent`), also those whose read was
//!   stopped: the large view of the photo in the preview, or a photo asked for while it
//!   was being read ahead, does not start from the beginning again.
//! - Pictures are made one at a time (one whole file and one decoded picture in
//!   memory). A request does not wait for one that was cancelled or for one of an
//!   earlier folder, and never longer than `SLOT_WAIT`: a read that never returns
//!   (a drive gone away) must not block the next picture.
//! - While a picture is read, no new thumbnail job of that folder starts
//!   (`Scheduler::hold`, which has its own time limit).
//! - Only files directly in the current folder are served.

use crate::cache::Cache;
use crate::listing;
use crate::reader::{Held, Source};
use crate::scheduler::Scheduler;
use crate::thumb;
use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Longest a request waits for the picture before it (not cancelled, same folder).
const SLOT_WAIT: Duration = Duration::from_secs(3);

/// Bytes of files kept for the next picture of the same photo, and how many files.
const RECENT_BYTES: u64 = 96 * 1024 * 1024;
const RECENT_FILES: usize = 6;
/// About what the large picture in a RAW file takes, until its size is known.
const RAW_PICTURE: u64 = 4 * 1024 * 1024;

#[derive(Default)]
pub struct Views {
    state: Mutex<State>,
    cv: Condvar,
    recent: Recent,
}

/// The files read last, newest first.
#[derive(Default)]
struct Recent(Mutex<Vec<(String, Arc<Held>)>>);

impl Recent {
    /// The place for the bytes of this version of the file. None: too big to keep.
    /// (Of a RAW file only the picture shown is read, see `raw`.)
    fn of(&self, path: &str, size: u64, mtime: i64) -> Option<Arc<Held>> {
        let raw = listing::image_kind(path) == Some(listing::Kind::Raw);
        let mut l = self.0.lock().unwrap();
        let old = l.iter().position(|(p, _)| p == path).map(|k| l.remove(k).1);
        if size > RECENT_BYTES && !raw {
            return None;
        }
        let h = old.filter(|h| (h.size, h.mtime) == (size, mtime)).unwrap_or_else(|| {
            let h = Held::new(size, mtime);
            if raw {
                h.expect(size.min(RAW_PICTURE));
            }
            Arc::new(h)
        });
        l.insert(0, (path.to_string(), h.clone()));
        // (Counted by their full size: they may still be growing.)
        let mut sum = 0;
        l.retain(|(_, h)| {
            sum += h.want();
            sum <= RECENT_BYTES
        });
        l.truncate(RECENT_FILES);
        Some(h)
    }
    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

#[derive(Default)]
struct State {
    /// channel -> cancel flag of its live request
    current: HashMap<String, Arc<AtomicBool>>,
    /// The request making a picture now: (id, folder session, cancel flag).
    active: Option<(u64, u64, Arc<AtomicBool>)>,
    next_id: u64,
}

#[derive(Debug, PartialEq)]
pub enum ViewError {
    /// Replaced or cancelled: nobody wants the result any more.
    Gone,
    /// Not served: not a picture, not in the current folder, or not openable.
    Refused(String),
    /// Could not be decoded.
    Failed(String),
}

pub struct Picture {
    pub jpeg: Vec<u8>,
    pub w: u32,
    pub h: u32,
    pub bytes_read: u64,
}

/// Holds the right to make a picture; gives it up when dropped.
struct Slot<'a> {
    views: &'a Views,
    id: u64,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut s = self.views.state.lock().unwrap();
        if s.active.as_ref().is_some_and(|a| a.0 == self.id) {
            s.active = None;
        }
        drop(s);
        self.views.cv.notify_all();
    }
}

impl Views {
    /// Starts a request on `ch`, cancelling the older ones it replaces.
    fn request(&self, ch: &str) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut s = self.state.lock().unwrap();
        if let Some(old) = s.current.insert(ch.to_string(), cancel.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        // (The large view stops the preview's read; both stop reading ahead.)
        for other in ["n", "p"].iter().take(match ch {
            "v" => 2,
            "p" => 1,
            _ => 0,
        }) {
            if let Some(f) = s.current.remove(*other) {
                f.store(true, Ordering::Relaxed);
            }
        }
        drop(s);
        self.cv.notify_all();
        cancel
    }

    /// Cancels the live request of `ch`, or of every channel.
    pub fn cancel(&self, ch: Option<&str>) {
        let mut s = self.state.lock().unwrap();
        let flags: Vec<_> = match ch {
            Some(c) => s.current.remove(c).into_iter().collect(),
            None => {
                self.recent.clear(); // (another folder)
                s.current.drain().map(|(_, f)| f).collect()
            }
        };
        for f in flags {
            f.store(true, Ordering::Relaxed);
        }
        drop(s);
        self.cv.notify_all();
    }

    /// Waits for the right to make a picture. `None`: cancelled meanwhile.
    fn slot(&self, gen: u64, cancel: &Arc<AtomicBool>) -> Option<Slot<'_>> {
        let start = Instant::now();
        let mut s = self.state.lock().unwrap();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let free = match &s.active {
                None => true,
                // Cancelled, or for a folder the user has left: its read may never
                // return, and its result is not wanted.
                Some((_, g, c)) => c.load(Ordering::Relaxed) || *g != gen || start.elapsed() >= SLOT_WAIT,
            };
            if free {
                s.next_id += 1;
                let id = s.next_id;
                s.active = Some((id, gen, cancel.clone()));
                return Some(Slot { views: self, id });
            }
            s = self.cv.wait_timeout(s, Duration::from_millis(50)).unwrap().0;
        }
    }

    /// Makes the picture of `path` (folder session `gen`) with its longest side at
    /// most `max`, for channel `ch`.
    pub fn make(&self, sched: &Scheduler, gen: u64, ch: &str, path: &str, max: u32) -> Result<Picture, ViewError> {
        let dir = sched.dir(gen).ok_or(ViewError::Gone)?;
        let p = Path::new(path);
        if p.components().any(|c| matches!(c, Component::ParentDir)) || p.parent() != Some(Path::new(&dir)) {
            return Err(ViewError::Refused("not in the current folder".into()));
        }
        let kind = listing::image_kind(path).ok_or_else(|| ViewError::Refused("not a picture".into()))?;
        let cancel = self.request(ch);
        let _slot = self.slot(gen, &cancel).ok_or(ViewError::Gone)?;
        // No new thumbnail job of this folder starts until this picture is done.
        let _hold = sched.hold(gen, cancel.clone()).ok_or(ViewError::Gone)?;
        let mut src = Source::open(p, cancel.clone()).map_err(|e| ViewError::Refused(e.to_string()))?;
        if let Some(h) = self.recent.of(path, src.size, src.mtime) {
            src.hold(h);
        }
        // A decoder bug (or hostile file) must not take the app down.
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thumb::view(&mut src, kind, max)));
        let img = match made {
            Ok(Ok(img)) => img,
            Ok(Err(thumb::Error::Io(e))) if e.kind() == std::io::ErrorKind::Interrupted => return Err(ViewError::Gone),
            Ok(Err(e)) => return Err(ViewError::Failed(e.to_string())),
            Err(_) => return Err(ViewError::Failed("decoder crashed".into())),
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(ViewError::Gone);
        }
        Ok(Picture { jpeg: thumb::encode_view(&img), w: img.width(), h: img.height(), bytes_read: src.bytes_read })
    }
}

/// Most reader threads alive at once. Only one read is wanted (the latest); more
/// are alive only while reads that never return (a drive gone away) hang on. When
/// all are stuck, new reads fail at once instead of adding threads.
pub const TAKEN_THREADS: usize = 4;

/// Answer of a read that was replaced or cancelled (the UI keeps waiting).
pub const GONE: &str = "gone";

/// Capture time of the selected file, read on demand.
///
/// - Reads run on their own threads, never on the async runtime that runs the
///   commands: a read that never returns cannot stop `open_folder` and the rest.
/// - Only the latest request is alive: a newer one (or `cancel`, when the folder
///   changes) cancels it, and its caller is answered `GONE` at once, even if its
///   thread is stuck.
/// - At most `TAKEN_THREADS` threads.
#[derive(Default)]
pub struct TakenReads {
    state: Mutex<TakenState>,
}

#[derive(Default)]
struct TakenState {
    /// The live request: id, cancel flag, and where its answer goes.
    current: Option<(u64, Arc<AtomicBool>, tauri::async_runtime::Sender<Result<String, String>>)>,
    threads: usize,
    next_id: u64,
}

impl TakenState {
    fn drop_current(&mut self) {
        if let Some((_, cancel, tx)) = self.current.take() {
            cancel.store(true, Ordering::Relaxed);
            let _ = tx.try_send(Err(GONE.into()));
        }
    }
}

impl TakenReads {
    pub async fn read(this: Arc<TakenReads>, cache: Arc<Cache>, path: String) -> Result<String, String> {
        let (tx, mut rx) = tauri::async_runtime::channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let id = {
            let mut s = this.state.lock().unwrap();
            s.drop_current();
            if s.threads >= TAKEN_THREADS {
                return Err("earlier reads have not returned".into());
            }
            s.threads += 1;
            s.next_id += 1;
            let id = s.next_id;
            s.current = Some((id, cancel.clone(), tx.clone()));
            id
        };
        let me = this.clone();
        let spawned = std::thread::Builder::new().name("taken".into()).spawn(move || {
            let r = if cancel.load(Ordering::Relaxed) {
                Err(GONE.into())
            } else {
                taken_of_file(&cache, &path, cancel).map_err(|e| e.to_string())
            };
            let mut s = me.state.lock().unwrap();
            s.threads -= 1;
            if s.current.as_ref().is_some_and(|c| c.0 == id) {
                s.current = None;
            }
            drop(s);
            let _ = tx.try_send(r);
        });
        if let Err(e) = spawned {
            let mut s = this.state.lock().unwrap();
            s.threads -= 1;
            if s.current.as_ref().is_some_and(|c| c.0 == id) {
                s.current = None;
            }
            return Err(e.to_string());
        }
        rx.recv().await.unwrap_or_else(|| Err(GONE.into()))
    }

    /// The live read is not wanted any more (another folder was opened).
    pub fn cancel(&self) {
        self.state.lock().unwrap().drop_current();
    }
}

/// Reads only the bytes holding the capture time; stored with the thumbnail if that
/// is of the same file version.
pub fn taken_of_file(cache: &Cache, path: &str, cancel: Arc<AtomicBool>) -> std::io::Result<String> {
    let kind = listing::image_kind(path).ok_or_else(|| std::io::Error::other("not a picture"))?;
    let mut src = Source::open(Path::new(path), cancel)?;
    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thumb::taken_only(&mut src, kind)))
        .map_err(|_| std::io::Error::other("unreadable record"))??;
    cache.set_taken(&[(path.to_string(), src.size, src.mtime, taken.clone())]);
    Ok(taken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::ThumbState;
    use crate::scheduler::Item;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pv-views-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn photos(dir: &Path, n: u8) -> Vec<Item> {
        (0..n)
            .map(|i| {
                let p = dir.join(format!("p{i}.jpg"));
                image::RgbImage::from_pixel(400, 300, image::Rgb([i * 30, 90, 50])).save(&p).unwrap();
                let size = std::fs::metadata(&p).unwrap().len();
                Item { path: p.to_string_lossy().into(), size: Some(size), mtime: Some(1), kind: listing::Kind::Jpeg, state: ThumbState::Missing }
            })
            .collect()
    }

    #[cfg(unix)]
    fn wait_done(sched: &Scheduler, n: usize, within: Duration) -> Duration {
        let t0 = Instant::now();
        while sched.progress().0 < n {
            assert!(t0.elapsed() < within, "thumbnails stalled at {:?}", sched.progress());
            std::thread::sleep(Duration::from_millis(10));
        }
        t0.elapsed()
    }

    /// Capture-time reads that never return, more of them than the async runtime
    /// has worker threads (one per CPU): another folder still opens (an async
    /// command, like `open_folder`) and its thumbnails are made; the reads that
    /// were replaced answer at once; once the stuck reads end, reading works again.
    #[cfg(unix)]
    #[test]
    fn stuck_capture_time_reads_block_nothing() {
        let a = tmp("taken-a");
        let b = tmp("taken-b");
        let cache = Arc::new(Cache::open(&a.join("cache")).unwrap());
        let sched = Scheduler::new(cache.clone(), |_| {});
        let reads = Arc::new(TakenReads::default());
        // Not dropped if the test fails: that would wait for the stuck threads.
        let rt = std::mem::ManuallyDrop::new(tauri::async_runtime::TokioRuntime::new().unwrap());
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()) + 2;
        let mut fifos = Vec::new();
        let mut pending = Vec::new();
        // A stuck read that is cancelled (another folder opened) is answered at once.
        let f = a.join("first.jpg");
        assert!(std::process::Command::new("mkfifo").arg(&f).status().unwrap().success());
        let first = rt.spawn(TakenReads::read(reads.clone(), cache.clone(), f.to_string_lossy().into()));
        fifos.push(f);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!first.is_finished());
        reads.cancel();
        assert_eq!(rt.block_on(first).unwrap(), Err(GONE.to_string()));
        for i in 0..n {
            let f = a.join(format!("stuck{i}.jpg"));
            assert!(std::process::Command::new("mkfifo").arg(&f).status().unwrap().success());
            pending.push(rt.spawn(TakenReads::read(reads.clone(), cache.clone(), f.to_string_lossy().into())));
            fifos.push(f);
            std::thread::sleep(Duration::from_millis(20));
        }

        // The user opens folder B: the command runs and B's thumbnails are made.
        let s2 = sched.clone();
        let items = photos(&b, 6);
        let bdir = b.to_string_lossy().to_string();
        let opened = rt.spawn(async move {
            let g = s2.begin(&bdir);
            s2.set_network(g, false);
            s2.set_items(g, items);
        });
        let t0 = Instant::now();
        while !opened.is_finished() {
            assert!(t0.elapsed() < Duration::from_secs(2), "opening another folder is stuck");
            std::thread::sleep(Duration::from_millis(10));
        }
        wait_done(&sched, 6, Duration::from_secs(5));

        // None is left waiting: the replaced reads were answered "gone" and, once
        // all reader threads were stuck (the cancelled first one still holds one),
        // the newer ones failed at once.
        let t0 = Instant::now();
        while !pending.iter().all(|h| h.is_finished()) {
            assert!(t0.elapsed() < Duration::from_secs(1), "reads still waiting");
            std::thread::sleep(Duration::from_millis(10));
        }
        let answers: Vec<_> = pending.into_iter().map(|h| rt.block_on(h).unwrap()).collect();
        assert!(answers[..TAKEN_THREADS - 1].iter().all(|r| r.as_ref().is_err_and(|e| e == GONE)), "{answers:?}");
        assert!(answers[TAKEN_THREADS - 1..].iter().all(|r| r.as_ref().is_err_and(|e| e != GONE)), "{answers:?}");
        assert_eq!(reads.state.lock().unwrap().threads, TAKEN_THREADS);

        // The drive comes back (writers open the pipes, so the opens return): the
        // reads end, and a photo can be read again.
        for f in fifos {
            std::thread::spawn(move || drop(std::fs::OpenOptions::new().write(true).open(f)));
        }
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([9, 9, 9]));
        let p = b.join("dated.jpg");
        std::fs::write(&p, crate::thumb::tests::exif_jpeg(&img, 1, Some("2024:08:01 12:34:56"), None)).unwrap();
        let t0 = Instant::now();
        loop {
            let r = rt.block_on(TakenReads::read(reads.clone(), cache.clone(), p.to_string_lossy().into()));
            if r.as_deref() == Ok("2024-08-01 12:34:56") {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(3), "reading did not come back: {r:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::mem::ManuallyDrop::into_inner(rt).shutdown_background();
        std::fs::remove_dir_all(a).ok();
        std::fs::remove_dir_all(b).ok();
    }

    /// A picture read that never returns, simulated with a named pipe nobody writes
    /// to (opening it blocks, like a file on a drive that went away). Afterwards:
    /// the next folder's thumbnails are made, and its pictures are served.
    #[cfg(unix)]
    #[test]
    fn a_read_that_never_returns_blocks_nothing() {
        let a = tmp("stuck-a");
        let b = tmp("stuck-b");
        let fifo = a.join("stuck.jpg");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let cache = Arc::new(Cache::open(&a.join("cache")).unwrap());
        let sched = Scheduler::new(cache, |_| {});
        let views = Arc::new(Views::default());

        // Folder A: the preview of the stuck file and then the large view of it.
        let ga = sched.begin(&a.to_string_lossy());
        let mut stuck = Vec::new();
        for ch in ["p", "v"] {
            let (s2, v2, f2) = (sched.clone(), views.clone(), fifo.to_string_lossy().to_string());
            stuck.push(std::thread::spawn(move || v2.make(&s2, ga, ch, &f2, 512)));
            std::thread::sleep(Duration::from_millis(100));
        }

        // The user moves to folder B: thumbnails go on as if nothing happened...
        let gb = sched.begin(&b.to_string_lossy());
        sched.set_network(gb, false);
        sched.set_items(gb, photos(&b, 6));
        wait_done(&sched, 6, Duration::from_secs(5));
        // ...and B's pictures are made at once.
        for ch in ["p", "v"] {
            let t0 = Instant::now();
            let pic = views.make(&sched, gb, ch, &b.join("p1.jpg").to_string_lossy(), 256).unwrap();
            assert_eq!((pic.w, pic.h), (256, 192));
            assert!(t0.elapsed() < Duration::from_secs(1), "{ch} waited {:?}", t0.elapsed());
        }

        // Within one folder too: a stuck large view, closed (cancelled), lets the
        // next picture through, and stops holding the thumbnails back.
        let fifo_b = b.join("stuck.jpg");
        assert!(std::process::Command::new("mkfifo").arg(&fifo_b).status().unwrap().success());
        let (s2, v2, f2) = (sched.clone(), views.clone(), fifo_b.to_string_lossy().to_string());
        stuck.push(std::thread::spawn(move || v2.make(&s2, gb, "v", &f2, 512)));
        std::thread::sleep(Duration::from_millis(100));
        views.cancel(Some("v"));
        let more = photos(&b, 9);
        sched.set_items(gb, more);
        wait_done(&sched, 9, Duration::from_secs(5));
        let t0 = Instant::now();
        views.make(&sched, gb, "p", &b.join("p2.jpg").to_string_lossy(), 256).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(1));

        // Let the stuck reads end (open the pipes for writing, then close them).
        for f in [&fifo, &fifo_b] {
            drop(std::fs::OpenOptions::new().write(true).open(f).unwrap());
        }
        for t in stuck {
            assert!(t.join().unwrap().is_err());
        }
        std::fs::remove_dir_all(a).ok();
        std::fs::remove_dir_all(b).ok();
    }

    /// The large view of the photo in the preview does not read the file again, nor does
    /// one whose read was stopped start from the beginning; a changed file is read anew.
    #[test]
    fn a_photo_is_read_once() {
        let d = tmp("recent");
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache, |_| {});
        let views = Views::default();
        let g = sched.begin(&d.to_string_lossy());
        photos(&d, 1);
        let p = d.join("p0.jpg");
        let ps = p.to_string_lossy().to_string();
        let size = std::fs::metadata(&p).unwrap().len();
        assert_eq!(views.make(&sched, g, "p", &ps, 256).unwrap().bytes_read, size);
        let large = views.make(&sched, g, "v", &ps, 4096).unwrap();
        assert_eq!((large.bytes_read, large.w), (0, 400));
        // A read stopped half way.
        let mut noise = 1u32;
        let big: Vec<u8> = (0..3 * 1024 * 1024 + 5).map(|_| ({ noise = noise.wrapping_mul(1664525).wrapping_add(1013904223); noise } >> 24) as u8).collect();
        let f = d.join("big.bin");
        std::fs::write(&f, &big).unwrap();
        let m = Source::open(&f, Arc::default()).unwrap();
        let part = Arc::new(Held::new(m.size, m.mtime));
        part.add(0, &big[..2 * 1024 * 1024]);
        let mut again = Source::open(&f, Arc::default()).unwrap();
        again.hold(part);
        assert!(again.read_all().unwrap() == big, "the same bytes");
        assert_eq!(again.bytes_read, big.len() as u64 - 2 * 1024 * 1024, "only the rest");
        // Changed since: read again from the start.
        std::thread::sleep(Duration::from_millis(20));
        image::RgbImage::from_pixel(300, 200, image::Rgb([1, 2, 3])).save(&p).unwrap();
        let size = std::fs::metadata(&p).unwrap().len();
        let new = views.make(&sched, g, "v", &ps, 4096).unwrap();
        assert_eq!((new.bytes_read, new.w), (size, 300));
        // Not without end: the oldest go, and what is too big is not kept.
        for k in 0..20 {
            views.recent.of(&format!("f{k}"), 30 * 1024 * 1024, 1);
        }
        assert_eq!(views.recent.0.lock().unwrap().iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["f19", "f18", "f17"]);
        assert!(views.recent.of("huge", RECENT_BYTES + 1, 1).is_none());
        views.cancel(None);
        assert!(views.recent.0.lock().unwrap().is_empty(), "another folder: let go");
        std::fs::remove_dir_all(d).ok();
    }

    /// A newer request on a channel cancels the older one; the large view cancels the
    /// preview (one read of the file, not two); other folders' files are not served.
    #[test]
    fn requests_replace_each_other_and_stay_in_the_folder() {
        let d = tmp("replace");
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache, |_| {});
        let views = Views::default();
        let p1 = views.request("p");
        let p2 = views.request("p");
        assert!(p1.load(Ordering::Relaxed) && !p2.load(Ordering::Relaxed));
        let v1 = views.request("v");
        assert!(p2.load(Ordering::Relaxed), "the large view stops the preview's read");
        let p3 = views.request("p");
        assert!(!v1.load(Ordering::Relaxed), "a preview does not stop the large view");
        let n1 = views.request("n");
        assert!(!p3.load(Ordering::Relaxed) && !v1.load(Ordering::Relaxed), "reading ahead stops nothing");
        let p3 = views.request("p");
        assert!(n1.load(Ordering::Relaxed), "...and gives way");
        views.cancel(None);
        assert!(v1.load(Ordering::Relaxed) && p3.load(Ordering::Relaxed));

        let g = sched.begin(&d.to_string_lossy());
        photos(&d, 1);
        let ok = d.join("p0.jpg").to_string_lossy().to_string();
        assert!(views.make(&sched, g, "p", &ok, 256).is_ok());
        let outside = std::env::temp_dir().join("elsewhere.jpg").to_string_lossy().to_string();
        assert!(matches!(views.make(&sched, g, "p", &outside, 256), Err(ViewError::Refused(_))));
        let sneaky = d.join("sub/../p0.jpg").to_string_lossy().to_string();
        assert!(matches!(views.make(&sched, g, "p", &sneaky, 256), Err(ViewError::Refused(_))));
        assert!(matches!(views.make(&sched, g, "p", &d.join("notes.txt").to_string_lossy(), 256), Err(ViewError::Refused(_))));
        // An old folder session: nobody is looking at it any more.
        sched.begin("/elsewhere");
        assert_eq!(views.make(&sched, g, "p", &ok, 256).err(), Some(ViewError::Gone));
        std::fs::remove_dir_all(d).ok();
    }
}
