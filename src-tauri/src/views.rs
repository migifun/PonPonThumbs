//! Pictures for viewing (`view://`): the preview ("p") and the large view ("v").
//!
//! - Per channel, one request is alive: a newer one cancels the older one's read.
//!   Asking for the large view also cancels the preview (the same file would
//!   otherwise be read twice). The UI cancels a channel when its picture is no
//!   longer wanted (folder changed, large view closed, selection cleared).
//! - Pictures are made one at a time (one whole file and one decoded picture in
//!   memory). A request does not wait for one that was cancelled or for one of an
//!   earlier folder, and never longer than `SLOT_WAIT`: a read that never returns
//!   (a drive gone away) must not block the next picture.
//! - While a picture is read, no new thumbnail job of that folder starts
//!   (`Scheduler::hold`, which has its own time limit).
//! - Only files directly in the current folder are served.

use crate::listing;
use crate::reader::Source;
use crate::scheduler::Scheduler;
use crate::thumb;
use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Longest a request waits for the picture before it (not cancelled, same folder).
const SLOT_WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Views {
    state: Mutex<State>,
    cv: Condvar,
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
        if ch == "v" {
            if let Some(p) = s.current.remove("p") {
                p.store(true, Ordering::Relaxed);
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
            None => s.current.drain().map(|(_, f)| f).collect(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{Cache, ThumbState};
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
