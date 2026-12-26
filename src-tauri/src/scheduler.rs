//! Decides which photo to read next, and how many at once.
//!
//! * Visible photos first, then the ones just below, then just above, then the rest.
//! * Cheap "read only the start" work before expensive "read the whole file" work;
//!   whole-file reads of off-screen photos are limited so they never hog the line.
//! * A few reads at a time on network drives (one disk head, one link), more on local disks.
//! * Switching folder cancels everything in flight for the old folder.

use crate::cache::{Cache, NewThumb, ThumbState};
use crate::listing::Kind;
use crate::reader::Source;
use crate::thumb;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const WORKERS: usize = 8;
/// Upper bound on bytes held by whole-file reads at the same time (each read keeps
/// the whole file in memory while decoding). One file is always allowed through.
const SLOW_BYTES_BUDGET: u64 = 384 * 1024 * 1024;
/// A read that failed for network reasons is tried again this many times.
const IO_RETRIES: u8 = 2;

fn trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("PV_TRACE").is_ok())
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    /// Unknown until the file is opened (names-only listing).
    pub size: Option<u64>,
    pub mtime: Option<i64>,
    pub kind: Kind,
    pub state: ThumbState,
}

/// Sent to the UI.
pub struct Update {
    pub gen: u64,
    pub items: Vec<ThumbUpdate>,
    pub done: usize,
    pub total: usize,
    pub elapsed_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Fast,
    Slow,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum JobState {
    Pending,
    Running,
    Done,
}

struct Job {
    item: Item,
    phase: Phase,
    st: JobState,
    /// Identifies this job, so results from an older job for the same path are ignored.
    token: u64,
    attempts: u8,
    not_before: Option<Instant>,
}

struct State {
    gen: u64,
    dir: String,
    jobs: Vec<Job>,
    index: HashMap<String, usize>,
    vis: (usize, usize),
    limit: usize,
    slow_limit: usize,
    running: usize,
    running_slow: usize,
    slow_bytes: u64,
    next_token: u64,
    /// Orders listings and results for the UI: a result with a higher number than a
    /// listing happened after it.
    seq: u64,
    cancel: Arc<AtomicBool>,
    started: Instant,
    /// Pictures the user is waiting for (preview, large view) being read: no new
    /// thumbnail job starts meanwhile, so they don't share the disk or network.
    /// See `held`: only for this folder, for a limited time, and not once cancelled.
    holds: Vec<HoldEntry>,
    next_hold: u64,
    hold_max: Duration,
}

struct HoldEntry {
    id: u64,
    gen: u64,
    until: Instant,
    cancel: Arc<AtomicBool>,
}

/// Longest a picture read may keep thumbnail jobs waiting. Reading a big photo
/// from a slow drive takes a second or two; past this, a read that never returns
/// (a drive gone away) must not stop the thumbnails.
const HOLD_MAX: Duration = Duration::from_secs(3);

/// See `Scheduler::hold`.
pub struct Hold {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.inner.state.lock().unwrap().holds.retain(|h| h.id != self.id);
        self.inner.cv.notify_all();
    }
}

/// A live hold pauses new jobs: one for the current folder, not cancelled, not too old.
fn held(s: &State) -> bool {
    let now = Instant::now();
    s.holds.iter().any(|h| h.gen == s.gen && now < h.until && !h.cancel.load(Ordering::Relaxed))
}

enum Outcome {
    Thumb(Vec<u8>),
    /// Could not decode; remembered until the file changes.
    Broken,
    /// I/O problem (network hiccup, file gone): shown as failed now, retried next time.
    Unreadable,
    /// The system's decoder is missing or failed (e.g. Windows without the HEVC
    /// extension): shown as failed now, not stored, tried again next launch.
    Unavailable,
}

struct Finished {
    gen: u64,
    dir: String,
    item: Item,
    outcome: Outcome,
    seq: u64,
    /// Videos: duration and frame version.
    video: Option<thumb::VideoMeta>,
    /// Capture time, if the job looked for it (see `crate::taken`).
    taken: Option<String>,
}

/// A finished thumbnail, as sent to the UI.
pub struct ThumbUpdate {
    pub path: String,
    pub state: ThumbState,
    pub seq: u64,
    pub size: Option<u64>,
    pub mtime: Option<i64>,
    /// Videos: duration in ms.
    pub dur: Option<u64>,
    /// Capture time (see `crate::taken`); None = not looked for.
    pub taken: Option<String>,
}

/// Whole-file reads of files whose size we don't know yet are budgeted at the most
/// we would read; corrected to the real size as soon as the file is open.
const UNKNOWN_SIZE_CHARGE: u64 = crate::reader::MAX_FULL_READ;

fn charge(item: &Item) -> u64 {
    item.size.unwrap_or(UNKNOWN_SIZE_CHARGE)
}

/// Same file version as far as we know: unknown sizes/times match anything.
fn same_version(a: &Item, b: &Item) -> bool {
    fn eq<T: PartialEq>(x: Option<T>, y: Option<T>) -> bool {
        match (x, y) {
            (Some(x), Some(y)) => x == y,
            _ => true,
        }
    }
    eq(a.size, b.size) && eq(a.mtime, b.mtime)
}

struct Inner {
    state: Mutex<State>,
    cv: Condvar,
    cache: Arc<Cache>,
    tx: Mutex<mpsc::Sender<Finished>>,
}

#[derive(Clone)]
pub struct Scheduler {
    inner: Arc<Inner>,
}

impl Scheduler {
    pub fn new(cache: Arc<Cache>, notify: impl Fn(Update) + Send + 'static) -> Self {
        Self::with_workers(cache, notify, WORKERS)
    }

    fn with_workers(cache: Arc<Cache>, notify: impl Fn(Update) + Send + 'static, workers: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                gen: 0,
                dir: String::new(),
                jobs: vec![],
                index: HashMap::new(),
                vis: (0, 40),
                limit: 4,
                slow_limit: 2,
                running: 0,
                running_slow: 0,
                slow_bytes: 0,
                next_token: 0,
                seq: 0,
                cancel: Arc::new(AtomicBool::new(false)),
                started: Instant::now(),
                holds: Vec::new(),
                next_hold: 0,
                hold_max: HOLD_MAX,
            }),
            cv: Condvar::new(),
            cache,
            tx: Mutex::new(tx),
        });
        for i in 0..workers {
            let inner = inner.clone();
            std::thread::Builder::new()
                .name(format!("thumb-{i}"))
                .spawn(move || worker(inner))
                .expect("spawn worker");
        }
        {
            let inner = inner.clone();
            std::thread::Builder::new()
                .name("thumb-writer".into())
                .spawn(move || writer(inner, rx, notify))
                .expect("spawn writer");
        }
        Self { inner }
    }

    /// Lets idle workers look for jobs again, e.g. jobs that were not ready
    /// (`thumb::ready`) and may be now.
    pub fn wake(&self) {
        // Taking the lock orders this after any worker that is about to wait.
        drop(self.inner.state.lock().unwrap());
        self.inner.cv.notify_all();
    }

    /// Starts a new folder session (cancelling the previous one). Returns its generation.
    /// Until `set_network` is called the session is treated as a network folder (cautious).
    pub fn begin(&self, dir: &str) -> u64 {
        let mut s = self.inner.state.lock().unwrap();
        s.cancel.store(true, Ordering::Relaxed);
        s.cancel = Arc::new(AtomicBool::new(false));
        s.gen += 1;
        s.dir = dir.to_string();
        s.jobs.clear();
        s.index.clear();
        s.vis = (0, 40);
        s.limit = 4;
        s.slow_limit = 2;
        s.started = Instant::now();
        let gen = s.gen;
        drop(s);
        // Holds of the old folder stop counting now.
        self.inner.cv.notify_all();
        gen
    }

    /// Local disks can take more parallel reads than a network drive.
    pub fn set_network(&self, gen: u64, network: bool) {
        let mut s = self.inner.state.lock().unwrap();
        if s.gen != gen || network {
            return;
        }
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        s.limit = cpus.clamp(2, WORKERS);
        s.slow_limit = s.limit;
        drop(s);
        self.inner.cv.notify_all();
    }

    /// Sets (or replaces, after a fresh listing) the files of the current session.
    /// Work already finished or running for a path is kept.
    /// Returns the state of each item as the UI should show it now (finished work
    /// included, even results that are not stored in the cache), and the sequence
    /// number to compare later results with. `None` if the user has moved on.
    pub fn set_items(&self, gen: u64, items: Vec<Item>) -> Option<(u64, Vec<ThumbState>)> {
        let mut s = self.inner.state.lock().unwrap();
        if s.gen != gen {
            return None;
        }
        let old_jobs = std::mem::take(&mut s.jobs);
        let old_index = std::mem::take(&mut s.index);
        let mut jobs = Vec::with_capacity(items.len());
        let mut index = HashMap::with_capacity(items.len());
        for mut item in items {
            let prev = old_index.get(&item.path).map(|&i| &old_jobs[i]).filter(|j| same_version(&j.item, &item));
            let job = match prev {
                Some(p) => Job {
                    item: Item {
                        state: p.item.state,
                        size: item.size.or(p.item.size),
                        mtime: item.mtime.or(p.item.mtime),
                        ..item
                    },
                    phase: p.phase,
                    st: p.st,
                    token: p.token,
                    attempts: p.attempts,
                    not_before: p.not_before,
                },
                None => {
                    if thumb::skip_reason(item.kind, item.size).is_some() {
                        item.state = ThumbState::Failed; // decided without reading the file
                    }
                    let st = if item.state == ThumbState::Missing { JobState::Pending } else { JobState::Done };
                    let phase = if thumb::has_fast_path(item.kind) { Phase::Fast } else { Phase::Slow };
                    s.next_token += 1;
                    Job { item, phase, st, token: s.next_token, attempts: 0, not_before: None }
                }
            };
            index.insert(job.item.path.clone(), jobs.len());
            jobs.push(job);
        }
        let states = jobs.iter().map(|j| j.item.state).collect();
        s.jobs = jobs;
        s.index = index;
        s.seq += 1;
        let seq = s.seq;
        drop(s);
        self.inner.cv.notify_all();
        Some((seq, states))
    }

    pub fn set_visible(&self, gen: u64, first: usize, last: usize) {
        let mut s = self.inner.state.lock().unwrap();
        if trace() {
            eprintln!("[pv] visible gen={gen} (current {}) {first}..{last}", s.gen);
        }
        if s.gen == gen {
            s.vis = (first, last.max(first));
            drop(s);
            self.inner.cv.notify_all();
        }
    }

    /// Pauses starting thumbnail jobs of folder session `gen` while the returned
    /// guard lives (running ones finish), for a picture the user is looking at right
    /// now. It stops counting when the user moves to another folder, when `cancel`
    /// is set, or after `HOLD_MAX`, even if the read never returns. `None`: `gen` is
    /// not the current session.
    pub fn hold(&self, gen: u64, cancel: Arc<AtomicBool>) -> Option<Hold> {
        let mut s = self.inner.state.lock().unwrap();
        if s.gen != gen {
            return None;
        }
        s.next_hold += 1;
        let id = s.next_hold;
        let until = Instant::now() + s.hold_max;
        s.holds.push(HoldEntry { id, gen, until, cancel });
        Some(Hold { inner: self.inner.clone(), id })
    }

    /// Waits while a picture the user is looking at is being read (for background
    /// work that is not a thumbnail job).
    pub fn hold_wait(&self) {
        let mut s = self.inner.state.lock().unwrap();
        while held(&s) {
            s = self.inner.cv.wait_timeout(s, Duration::from_millis(100)).unwrap().0;
        }
    }

    /// Folder of session `gen`, if it is the current one.
    pub fn dir(&self, gen: u64) -> Option<String> {
        let s = self.inner.state.lock().unwrap();
        (s.gen == gen).then(|| s.dir.clone())
    }

    /// Cancellation flag of a session (shared with its file reads), for the folder listing.
    pub fn cancel_flag(&self, gen: u64) -> Option<Arc<AtomicBool>> {
        let s = self.inner.state.lock().unwrap();
        (s.gen == gen).then(|| s.cancel.clone())
    }

    /// Blocks until session `gen` has nothing left to read. `false` if the user has
    /// moved on to another folder meanwhile.
    pub fn wait_idle(&self, gen: u64) -> bool {
        let mut s = self.inner.state.lock().unwrap();
        loop {
            if s.gen != gen {
                return false;
            }
            if s.running == 0 && s.jobs.iter().all(|j| j.st == JobState::Done) {
                return true;
            }
            s = self.inner.cv.wait_timeout(s, Duration::from_millis(500)).unwrap().0;
        }
    }

    pub fn progress(&self) -> (usize, usize) {
        let s = self.inner.state.lock().unwrap();
        (s.jobs.iter().filter(|j| j.st == JobState::Done).count(), s.jobs.len())
    }
}

/// Lower is sooner.
///
/// 0 on screen, quick read      1 on screen, whole-file read
/// 2 next 2 pages, quick        3 previous page, quick
/// 4 next/previous page, whole-file   5 everything else, quick
/// 6 everything else, whole-file
/// Whole-file reads off screen (4, 6) are additionally limited in number.
fn priority(i: usize, phase: Phase, kind: Kind, vis: (usize, usize)) -> (u8, usize) {
    let (first, last) = vis;
    if kind == Kind::Video {
        // Video frames only after every photo, visible ones first.
        let dist = if i < first { first - i } else { i.saturating_sub(last) };
        return (7, dist);
    }
    let page = (last - first + 1).max(20);
    if i >= first && i <= last {
        return (if phase == Phase::Fast { 0 } else { 1 }, i - first);
    }
    let dist = if i > last { i - last } else { first - i };
    match phase {
        Phase::Fast if i > last && dist <= page * 2 => (2, dist),
        Phase::Fast if i < first && dist <= page => (3, dist),
        Phase::Fast => (5, dist),
        Phase::Slow if dist <= page => (4, dist),
        Phase::Slow => (6, dist),
    }
}

fn pick(s: &State) -> Option<usize> {
    if s.running >= s.limit || held(s) {
        return None;
    }
    let slow_ok = s.running_slow < s.slow_limit;
    // Video frames only once every photo is finished: not while photos wait for a
    // retry, for room in the memory budget or for a whole-file-read slot.
    let photos_left = s.jobs.iter().any(|j| j.item.kind != Kind::Video && j.st != JobState::Done);
    let now = Instant::now();
    let mut best: Option<((u8, usize), usize)> = None;
    for (i, j) in s.jobs.iter().enumerate() {
        if j.st != JobState::Pending || j.not_before.is_some_and(|t| t > now) {
            continue;
        }
        if photos_left && j.item.kind == Kind::Video {
            continue;
        }
        // Windows HEIC while the decoder check runs: leave the worker to others.
        if !thumb::ready(j.item.kind) {
            continue;
        }
        // Keep the memory held by whole-file reads bounded.
        if j.phase == Phase::Slow && s.slow_bytes > 0 && s.slow_bytes + charge(&j.item) > SLOW_BYTES_BUDGET {
            continue;
        }
        let p = priority(i, j.phase, j.item.kind, s.vis);
        // Off-screen whole-file reads only while there is room for them.
        if (p.0 == 4 || p.0 == 6) && !slow_ok {
            continue;
        }
        if best.map_or(true, |(bp, _)| p < bp) {
            best = Some((p, i));
            if p == (0, 0) {
                break;
            }
        }
    }
    best.map(|(_, i)| i)
}

fn worker(inner: Arc<Inner>) {
    loop {
        // Wait for work.
        let (gen, dir, item, phase, token, cancel) = {
            let mut s = inner.state.lock().unwrap();
            loop {
                if let Some(i) = pick(&s) {
                    let j = &mut s.jobs[i];
                    j.st = JobState::Running;
                    let (item, phase, token) = (j.item.clone(), j.phase, j.token);
                    s.running += 1;
                    if phase == Phase::Slow {
                        s.running_slow += 1;
                        s.slow_bytes += charge(&item);
                    }
                    break (s.gen, s.dir.clone(), item, phase, token, s.cancel.clone());
                }
                // Timed wait: retries become due, and holds run out, without anyone
                // notifying us.
                let wait = if s.holds.is_empty() { 500 } else { 100 };
                s = inner.cv.wait_timeout(s, Duration::from_millis(wait)).unwrap().0;
            }
        };

        let t0 = Instant::now();
        // A bug in a decoder (or a hostile file) must not take the worker down with it.
        let seen = std::cell::Cell::new(None);
        let charged = std::cell::Cell::new(if phase == Phase::Slow { charge(&item) } else { 0 });
        let on_open = |size: u64, mtime: i64| {
            seen.set(Some((size, mtime)));
            if phase == Phase::Slow {
                recharge(&inner, &charged, size);
            }
        };
        let video = std::cell::Cell::new(None);
        let taken = std::cell::Cell::new(None);
        let result = guarded(|| run_job(&item, phase, cancel.clone(), &on_open, &video, &taken));
        // What the open file handle said: the real size/time, stored with the thumbnail.
        let mut item = item;
        let charged = charged.get();
        if let Some((size, mtime)) = seen.get() {
            item.size = Some(size);
            item.mtime = Some(mtime);
        }
        if trace() {
            let r = match &result {
                JobResult::Done(Outcome::Thumb(_)) => "ok",
                JobResult::Done(_) => "failed",
                JobResult::NeedFull => "need-full",
                JobResult::Cancelled => "cancelled",
            };
            eprintln!("[pv] {:?} {} -> {r} in {} ms", phase, item.path, t0.elapsed().as_millis());
        }

        let send = finish_job(&inner, gen, token, &item, charged, phase, result);
        inner.cv.notify_all();
        if let Some((outcome, seq)) = send {
            let _ = inner.tx.lock().unwrap().send(Finished { gen, dir, item, outcome, seq, video: video.take(), taken: taken.take() });
        }
    }
}

/// Whole-file read whose size is now known (file open): budget the real size from
/// now on, so the memory cap holds and smaller files let others start.
fn recharge(inner: &Inner, charged: &std::cell::Cell<u64>, size: u64) {
    let real = size.min(crate::reader::MAX_FULL_READ);
    let mut s = inner.state.lock().unwrap();
    s.slow_bytes = s.slow_bytes - charged.get() + real;
    charged.set(real);
    drop(s);
    inner.cv.notify_all();
}

/// Records a job's result. Returns what should be stored/shown, if anything.
/// `charged` is what was added to the whole-file budget when the job started;
/// `item` carries the size/time seen when the file was opened, if it was.
fn finish_job(
    inner: &Inner,
    gen: u64,
    token: u64,
    item: &Item,
    charged: u64,
    phase: Phase,
    result: JobResult,
) -> Option<(Outcome, u64)> {
    let mut s = inner.state.lock().unwrap();
    s.running -= 1;
    if phase == Phase::Slow {
        s.running_slow -= 1;
        s.slow_bytes -= charged;
    }
    if s.gen != gen {
        // Old folder. A finished thumbnail is still worth keeping in the cache.
        return match result {
            JobResult::Done(o @ (Outcome::Thumb(_) | Outcome::Broken)) => Some((o, 0)),
            _ => None,
        };
    }
    let Some(&i) = s.index.get(&item.path) else { return None };
    let j = &mut s.jobs[i];
    if j.token != token {
        // The file changed (new listing) while we were reading the old version: drop it.
        return None;
    }
    // What the open file handle said is the freshest we know (the listing may be
    // older); the result is stored with it, so a later listing that differs redoes it.
    if item.size.is_some() {
        j.item.size = item.size;
        j.item.mtime = item.mtime;
    }
    match result {
        JobResult::NeedFull => {
            j.phase = Phase::Slow;
            j.st = JobState::Pending;
            None
        }
        JobResult::Cancelled => {
            j.st = JobState::Pending;
            None
        }
        JobResult::Done(Outcome::Unreadable) if j.attempts < IO_RETRIES => {
            // Probably a network hiccup: try again a little later.
            j.attempts += 1;
            j.st = JobState::Pending;
            j.not_before = Some(Instant::now() + Duration::from_millis(1500 * j.attempts as u64));
            None
        }
        JobResult::Done(o) => {
            j.st = JobState::Done;
            j.item.state = if matches!(o, Outcome::Thumb(_)) { ThumbState::Ready } else { ThumbState::Failed };
            s.seq += 1;
            Some((o, s.seq))
        }
    }
}

fn guarded(f: impl FnOnce() -> JobResult) -> JobResult {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => {
            log::warn!("thumbnail job panicked; marking file as broken");
            JobResult::Done(Outcome::Broken)
        }
    }
}

enum JobResult {
    Done(Outcome),
    NeedFull,
    Cancelled,
}

/// `on_open` is told the real size and time as soon as the file is open.
/// Videos report their duration and frame version through `video`; the capture
/// time found on the way goes to `taken`.
fn run_job(
    item: &Item,
    phase: Phase,
    cancel: Arc<AtomicBool>,
    on_open: &dyn Fn(u64, i64),
    video: &std::cell::Cell<Option<thumb::VideoMeta>>,
    taken: &std::cell::Cell<Option<String>>,
) -> JobResult {
    use std::io::ErrorKind;
    let mut src = match Source::open(Path::new(&item.path), cancel.clone()) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::Interrupted => return JobResult::Cancelled,
        Err(_) => return JobResult::Done(Outcome::Unreadable),
    };
    on_open(src.size, src.mtime);
    if let Some(why) = thumb::skip_reason(item.kind, Some(src.size)) {
        log::info!("not making a thumbnail for {}: {why}", item.path);
        // "Too large" is the file's own; "this computer cannot decode the kind"
        // (e.g. the HEIC check ended without a decoder after this job was queued)
        // must not be remembered for the file.
        return JobResult::Done(skip_outcome(thumb::supported(item.kind)));
    }
    let io_err = |e: &std::io::Error| {
        if e.kind() == ErrorKind::Interrupted || cancel.load(Ordering::Relaxed) {
            JobResult::Cancelled
        } else {
            JobResult::Done(Outcome::Unreadable)
        }
    };
    if item.kind == Kind::Video {
        // Index + one key frame; never a whole-file read. No frame = shown as a video tile.
        return match thumb::video(&mut src) {
            Ok((t, meta)) => {
                taken.set(meta.taken.clone());
                video.set(Some(meta));
                JobResult::Done(t.map_or(Outcome::Broken, |t| Outcome::Thumb(t.jpeg)))
            }
            Err(thumb::Error::Decode(e)) => {
                log::info!("cannot read video index of {}: {e}", item.path);
                JobResult::Done(Outcome::Broken)
            }
            Err(thumb::Error::Unavailable(e)) => {
                log::info!("no decoder for {} now: {e}", item.path);
                JobResult::Done(Outcome::Unavailable)
            }
            Err(thumb::Error::Io(e)) => io_err(&e),
        };
    }
    match phase {
        Phase::Fast => match thumb::fast(&mut src, item.kind) {
            Ok(Some(t)) => {
                taken.set(t.taken);
                JobResult::Done(Outcome::Thumb(t.jpeg))
            }
            Ok(None) | Err(thumb::Error::Decode(_)) => JobResult::NeedFull,
            Err(thumb::Error::Unavailable(e)) => {
                log::info!("no decoder for {} now: {e}", item.path);
                JobResult::Done(Outcome::Unavailable)
            }
            Err(thumb::Error::Io(e)) => io_err(&e),
        },
        Phase::Slow => match thumb::full(&mut src, item.kind) {
            Ok(t) => {
                taken.set(t.taken);
                JobResult::Done(Outcome::Thumb(t.jpeg))
            }
            Err(thumb::Error::Decode(e)) => {
                log::info!("cannot make thumbnail for {}: {e}", item.path);
                JobResult::Done(Outcome::Broken)
            }
            Err(thumb::Error::Unavailable(e)) => {
                log::info!("no decoder for {} now: {e}", item.path);
                JobResult::Done(Outcome::Unavailable)
            }
            Err(thumb::Error::Io(e)) => io_err(&e),
        },
    }
}

/// What a skipped file ends as: `Broken` (remembered) only if this computer could
/// decode its kind, i.e. the file itself is the reason.
fn skip_outcome(kind_supported: bool) -> Outcome {
    if kind_supported {
        Outcome::Broken
    } else {
        Outcome::Unavailable
    }
}

/// Stores finished thumbnails in batches and tells the UI.
fn writer(inner: Arc<Inner>, rx: mpsc::Receiver<Finished>, notify: impl Fn(Update)) {
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        let deadline = Instant::now() + Duration::from_millis(40);
        while batch.len() < 64 {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(f) => batch.push(f),
                Err(_) => break,
            }
        }
        let rows: Vec<NewThumb> = batch
            .iter()
            .filter_map(|f| {
                let jpeg = match &f.outcome {
                    Outcome::Thumb(d) => Some(d.as_slice()),
                    Outcome::Broken => None,
                    Outcome::Unreadable | Outcome::Unavailable => return None,
                };
                // Unknown only if the file could not even be opened (or a decoder panicked
                // before): stored as 0, which the next listing with real sizes won't match.
                Some(NewThumb {
                    path: &f.item.path,
                    dir: &f.dir,
                    size: f.item.size.unwrap_or(0),
                    mtime: f.item.mtime.unwrap_or(0),
                    jpeg,
                    dur: f.video.as_ref().and_then(|v| v.dur),
                    taken: f.taken.as_deref(),
                    // Every stored video result carries a frame version, also when its
                    // index could not be read or the job panicked: a video without one
                    // counts as "from before frames" and would be read again each visit.
                    fver: f
                        .video
                        .as_ref()
                        .map(|v| v.fver)
                        .or((f.item.kind == Kind::Video).then_some(thumb::VIDEO_FRAME_VERSION)),
                })
            })
            .collect();
        inner.cache.put_thumbs(&rows);

        let (gen, done, total, elapsed_ms) = {
            let s = inner.state.lock().unwrap();
            let done = s.jobs.iter().filter(|j| j.st == JobState::Done).count();
            (s.gen, done, s.jobs.len(), s.started.elapsed().as_millis() as u64)
        };
        let items: Vec<ThumbUpdate> = batch
            .into_iter()
            .filter(|f| f.gen == gen)
            .map(|f| ThumbUpdate {
                state: if matches!(f.outcome, Outcome::Thumb(_)) { ThumbState::Ready } else { ThumbState::Failed },
                seq: f.seq,
                size: f.item.size,
                mtime: f.item.mtime,
                dur: f.video.as_ref().and_then(|v| v.dur),
                taken: f.taken,
                path: f.item.path,
            })
            .collect();
        if done == total && !items.is_empty() {
            eprintln!("[pv] all {total} thumbnails ready after {elapsed_ms} ms");
        }
        if !items.is_empty() {
            notify(Update { gen, items, done, total, elapsed_ms });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing;

    #[test]
    fn visible_first() {
        let vis = (100, 130);
        // Video frames wait for every photo, even far-away whole-file reads...
        assert!(priority(5000, Phase::Slow, Kind::Other, vis) < priority(110, Phase::Fast, Kind::Video, vis));
        // ...and among videos, the visible ones go first.
        assert!(priority(110, Phase::Fast, Kind::Video, vis) < priority(200, Phase::Fast, Kind::Video, vis));
        assert!(priority(110, Phase::Fast, Kind::Jpeg, vis) < priority(131, Phase::Fast, Kind::Jpeg, vis));
        assert!(priority(131, Phase::Fast, Kind::Jpeg, vis) < priority(99, Phase::Fast, Kind::Jpeg, vis));
        assert!(priority(99, Phase::Fast, Kind::Jpeg, vis) < priority(500, Phase::Fast, Kind::Jpeg, vis));
        assert!(priority(131, Phase::Slow, Kind::Jpeg, vis) < priority(500, Phase::Fast, Kind::Jpeg, vis));
        assert!(priority(500, Phase::Fast, Kind::Jpeg, vis) < priority(400, Phase::Slow, Kind::Jpeg, vis));
        assert!(priority(130, Phase::Slow, Kind::Jpeg, vis) < priority(131, Phase::Fast, Kind::Jpeg, vis));
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pv-sched-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn item(path: &str, size: u64, mtime: i64) -> Item {
        let kind = listing::image_kind(path).unwrap_or(Kind::Other);
        Item { path: path.into(), size: Some(size), mtime: Some(mtime), kind, state: ThumbState::Missing }
    }

    /// Scheduler whose jobs we drive by hand (no worker threads).
    fn manual(name: &str) -> (Scheduler, std::path::PathBuf) {
        let d = tmp(name);
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        (Scheduler::with_workers(cache, |_| {}, 0), d)
    }

    /// Takes the next job like a worker would.
    fn take(sched: &Scheduler) -> (u64, u64, Item, Phase) {
        let mut s = sched.inner.state.lock().unwrap();
        let i = pick(&s).expect("a job");
        let j = &mut s.jobs[i];
        j.st = JobState::Running;
        let r = (j.token, j.item.clone(), j.phase);
        s.running += 1;
        if r.2 == Phase::Slow {
            s.running_slow += 1;
            s.slow_bytes += charge(&r.1);
        }
        (s.gen, r.0, r.1, r.2)
    }

    fn job_state(sched: &Scheduler, path: &str) -> (JobState, ThumbState) {
        let s = sched.inner.state.lock().unwrap();
        let j = &s.jobs[s.index[path]];
        (j.st, j.item.state)
    }

    /// A picture read that never returns (a dead network drive) must not stop the
    /// thumbnails of the next folder.
    #[test]
    fn a_stuck_picture_read_does_not_stop_other_folders() {
        let d = tmp("stuckhold");
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache, |_| {});
        let old = sched.begin("/old");
        // The read for the old folder's preview hangs: its hold is never released.
        std::mem::forget(sched.hold(old, Arc::new(AtomicBool::new(false))));
        let mut list = Vec::new();
        for i in 0..5 {
            let p = d.join(format!("p{i}.jpg"));
            image::RgbImage::from_pixel(300, 200, image::Rgb([i * 40, 90, 50])).save(&p).unwrap();
            list.push(item(&p.to_string_lossy(), std::fs::metadata(&p).unwrap().len(), 1));
        }
        let gen = sched.begin(&d.to_string_lossy());
        sched.set_network(gen, false);
        sched.set_items(gen, list);
        let t0 = Instant::now();
        while sched.progress().0 < 5 {
            assert!(t0.elapsed() < Duration::from_secs(5), "thumbnails stalled at {:?}", sched.progress());
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_dir_all(d).ok();
    }

    /// While a picture the user waits for is read, no thumbnail job starts.
    #[test]
    fn hold_pauses_new_jobs() {
        let (sched, d) = manual("hold");
        let gen = sched.begin("/x");
        sched.set_network(gen, false);
        sched.set_items(gen, vec![item("/x/a.jpg", 1, 1), item("/x/b.jpg", 1, 1)]);
        take(&sched);
        let flag = || Arc::new(AtomicBool::new(false));
        let can_pick = || pick(&sched.inner.state.lock().unwrap()).is_some();
        let h = sched.hold(gen, flag());
        let h2 = sched.hold(gen, flag());
        assert!(!can_pick());
        drop(h);
        assert!(!can_pick(), "still held by the other");
        drop(h2);
        assert!(can_pick());
        // A cancelled read no longer holds anything, even before it returns.
        let cancel = flag();
        let h3 = sched.hold(gen, cancel.clone());
        assert!(!can_pick());
        cancel.store(true, Ordering::Relaxed);
        assert!(can_pick());
        drop(h3);
        // Nor does one that has gone on too long (a read that never returns).
        sched.inner.state.lock().unwrap().hold_max = Duration::from_millis(50);
        let stuck = sched.hold(gen, flag());
        assert!(!can_pick());
        std::thread::sleep(Duration::from_millis(80));
        assert!(can_pick());
        std::mem::forget(stuck);
        // Holds are for the current folder only.
        assert!(sched.hold(gen - 1, flag()).is_none());
        std::fs::remove_dir_all(d).ok();
    }

    /// Real files, real workers: good photos get thumbnails, and broken files (including
    /// ones that used to panic the HEIC parser) all end up "done" without stalling anything.
    #[test]
    fn broken_files_never_stall_the_queue() {
        let d = tmp("e2e");
        let mut items = Vec::new();
        for i in 0..6 {
            let p = d.join(format!("good{i}.jpg"));
            image::RgbImage::from_pixel(300, 200, image::Rgb([i * 40, 100, 50])).save(&p).unwrap();
            items.push(p);
        }
        let heic = crate::heif::tests::sample_heic(b"THUMB");
        let broken: Vec<(&str, Vec<u8>)> = vec![
            ("bad0.heic", heic[..40].to_vec()),
            ("bad1.heic", heic.iter().map(|b| b ^ 0x5A).collect()),
            ("bad2.heic", heic.clone()),
            ("bad3.jpg", vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 2, 1, 2, 3]),
            ("bad4.png", vec![]),
            ("bad5.jpg", b"not a jpeg at all".to_vec()),
        ];
        for (n, b) in &broken {
            std::fs::write(d.join(n), b).unwrap();
            items.push(d.join(n));
        }
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache.clone(), |_| {});
        let gen = sched.begin(&d.to_string_lossy());
        sched.set_network(gen, false);
        let list: Vec<Item> = items
            .iter()
            .map(|p| item(&p.to_string_lossy(), std::fs::metadata(p).unwrap().len(), 1))
            .collect();
        let total = list.len();
        sched.set_items(gen, list);
        let t0 = Instant::now();
        while sched.progress().0 < total {
            assert!(t0.elapsed() < Duration::from_secs(20), "stalled at {:?}", sched.progress());
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = sched.inner.state.lock().unwrap();
        assert_eq!((s.running, s.running_slow, s.slow_bytes), (0, 0, 0));
        drop(s);
        // Give the writer a moment, then check the cache.
        std::thread::sleep(Duration::from_millis(300));
        for i in 0..6 {
            assert!(cache.get_thumb(&d.join(format!("good{i}.jpg")).to_string_lossy()).is_some());
        }
        std::fs::remove_dir_all(d).ok();
    }

    /// Videos whose index cannot be read (garbage, no video track) are remembered
    /// like any other result: opening the folder again uses the cache and reads
    /// nothing (their frame version is stored too, see the writer).
    #[test]
    fn unreadable_videos_are_not_read_again() {
        let d = tmp("badvideo");
        std::fs::write(d.join("garbage.mov"), b"this is not a movie at all, just some words").unwrap();
        let (mut audio, _, _) = crate::video::tests::sample_video(8192, false, false);
        let at = audio.windows(4).position(|w| w == b"vide").unwrap();
        audio[at..at + 4].copy_from_slice(b"soun");
        std::fs::write(d.join("audio.mp4"), &audio).unwrap();
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/test/clip-h264.mp4");
        std::fs::copy(clip, d.join("clip.mp4")).unwrap();
        let names = ["garbage.mov", "audio.mp4", "clip.mp4"];
        let dir = d.to_string_lossy().to_string();
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache.clone(), |_| {});
        let path = |n: &str| d.join(n).to_string_lossy().to_string();

        let gen = sched.begin(&dir);
        sched.set_network(gen, false);
        let size = |n: &str| std::fs::metadata(d.join(n)).unwrap().len();
        sched.set_items(gen, names.iter().map(|n| item(&path(n), size(n), 1)).collect());
        let t0 = Instant::now();
        while sched.progress().0 < names.len() {
            assert!(t0.elapsed() < Duration::from_secs(20), "stalled at {:?}", sched.progress());
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300)); // the writer
        let stored = cache.states_for_dir(&dir);
        for n in names {
            assert!(stored.contains_key(&path(n)), "{n} counts as done in the cache");
        }

        // Second visit, as the listing does it (lib.rs): states from the cache.
        let known = cache.states_for_dir(&dir);
        let gen = sched.begin(&dir);
        sched.set_network(gen, false);
        let again: Vec<Item> = names
            .iter()
            .map(|n| {
                let (sz, mt, ok) = known[&path(n)];
                Item { state: if ok { ThumbState::Ready } else { ThumbState::Failed }, ..item(&path(n), sz, mt) }
            })
            .collect();
        let (_, st) = sched.set_items(gen, again).unwrap();
        assert_eq!(&st[..2], &[ThumbState::Failed, ThumbState::Failed]);
        if cfg!(target_os = "macos") {
            assert_eq!(st[2], ThumbState::Ready);
        }
        assert_eq!(sched.progress(), (3, 3), "nothing to do on the second visit");
        std::fs::remove_dir_all(d).ok();
    }

    /// Names-only listing: sizes/times unknown. The workers learn them from the open
    /// file and store them with the thumbnail, so the next visit can check the cache.
    #[test]
    fn unknown_sizes_are_learned_from_the_open_file() {
        let d = tmp("unknown");
        let mut paths = Vec::new();
        for i in 0..4 {
            let p = d.join(format!("p{i}.jpg"));
            image::RgbImage::from_pixel(120 + i * 10, 80, image::Rgb([200, 10, 10])).save(&p).unwrap();
            paths.push(p);
        }
        std::fs::write(d.join("broken.png"), b"nope").unwrap();
        paths.push(d.join("broken.png"));
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache.clone(), |_| {});
        let dir = d.to_string_lossy().into_owned();
        let gen = sched.begin(&dir);
        sched.set_network(gen, false);
        let list: Vec<Item> = paths
            .iter()
            .map(|p| {
                let path = p.to_string_lossy().into_owned();
                Item { kind: listing::image_kind(&path).unwrap(), path, size: None, mtime: None, state: ThumbState::Missing }
            })
            .collect();
        sched.set_items(gen, list);
        assert!(sched.wait_idle(gen));
        assert_eq!(sched.progress(), (5, 5));
        std::thread::sleep(Duration::from_millis(300)); // writer
        let rows = cache.states_for_dir(&dir);
        for p in &paths {
            let md = std::fs::metadata(p).unwrap();
            let mtime = listing::system_time_ms(md.modified());
            let row = rows[&*p.to_string_lossy()];
            assert_eq!((row.0, row.1), (md.len(), mtime), "{p:?}");
            // Cached state is valid both with the real values and while still unknown.
            assert_ne!(crate::cache::state_of(Some(&row), Some(md.len()), Some(mtime)), ThumbState::Missing);
            assert_ne!(crate::cache::state_of(Some(&row), None, None), ThumbState::Missing);
        }
        assert!(rows[&*paths[0].to_string_lossy()].2, "thumbnail stored");
        assert!(!rows[&*paths[4].to_string_lossy()].2, "broken remembered");
        // The jobs know the sizes now; a later names-only listing keeps the finished work.
        let again: Vec<Item> = paths
            .iter()
            .map(|p| {
                let path = p.to_string_lossy().into_owned();
                Item { kind: listing::image_kind(&path).unwrap(), path, size: None, mtime: None, state: ThumbState::Missing }
            })
            .collect();
        sched.set_items(gen, again);
        assert_eq!(sched.progress(), (5, 5));
        // A switch to another folder ends the wait.
        let g2 = sched.begin("/elsewhere");
        assert!(!sched.wait_idle(gen));
        assert!(sched.wait_idle(g2));
        std::fs::remove_dir_all(d).ok();
    }

    /// A job started with unknown size: the size seen at open time is what counts
    /// (and what the budget is released with is what was charged).
    #[test]
    fn size_seen_at_open_is_recorded() {
        let (sched, d) = manual("verchk");
        let gen = sched.begin("/x");
        let mut it = item("/x/a.png", 0, 0);
        it.size = None;
        it.mtime = None;
        sched.set_items(gen, vec![it]);
        let (g, token, mut it, phase) = take(&sched);
        let charged = charge(&it);
        assert_eq!(charged, UNKNOWN_SIZE_CHARGE);
        // Size check: the file is 200 bytes (same job kept, token unchanged).
        sched.set_items(gen, vec![item("/x/a.png", 200, 2)]);
        // But the worker saw 100 bytes when it opened the file.
        it.size = Some(100);
        it.mtime = Some(1);
        let out = finish_job(&sched.inner, g, token, &it, charged, phase, JobResult::Done(Outcome::Thumb(vec![1])));
        assert!(matches!(out, Some((Outcome::Thumb(_), _))));
        assert_eq!(job_state(&sched, "/x/a.png"), (JobState::Done, ThumbState::Ready));
        let s = sched.inner.state.lock().unwrap();
        assert_eq!(s.slow_bytes, 0, "budget released with what was charged");
        assert_eq!((s.jobs[0].item.size, s.jobs[0].item.mtime), (Some(100), Some(1)));
        std::fs::remove_dir_all(d).ok();
    }

    /// Whole-file reads of files with unknown size are budgeted at the most we would
    /// read, then at their real size once open.
    #[test]
    fn unknown_size_whole_reads_stay_within_budget() {
        let (sched, d) = manual("unkbudget");
        let gen = sched.begin("/x");
        sched.set_network(gen, false);
        let unknown = |p: &str| Item { size: None, mtime: None, ..item(p, 0, 0) };
        sched.set_items(gen, (0..4).map(|i| unknown(&format!("/x/{i}.png"))).collect());
        let (_, _, a, _) = take(&sched);
        let (_, _, _b, _) = take(&sched);
        // Two possible 150 MB reads held: a third would break the 384 MB cap.
        assert_eq!(sched.inner.state.lock().unwrap().slow_bytes, 2 * crate::reader::MAX_FULL_READ);
        assert!(pick(&sched.inner.state.lock().unwrap()).is_none());
        // `a` turns out to be 1 MB: room for more.
        let charged = std::cell::Cell::new(charge(&a));
        recharge(&sched.inner, &charged, 1 << 20);
        assert_eq!(charged.get(), 1 << 20);
        assert_eq!(sched.inner.state.lock().unwrap().slow_bytes, crate::reader::MAX_FULL_READ + (1 << 20));
        assert!(pick(&sched.inner.state.lock().unwrap()).is_some());
        std::fs::remove_dir_all(d).ok();
    }

    /// The UI is told what the scheduler knows: a photo that could not be read is
    /// "failed" (no cache row, but finished), and results are ordered after listings.
    #[test]
    fn listing_states_come_from_finished_jobs() {
        let (sched, d) = manual("states");
        let gen = sched.begin("/x");
        let unknown = |p: &str| Item { size: None, mtime: None, ..item(p, 0, 0) };
        let (seq1, st) = sched.set_items(gen, vec![unknown("/x/a.png"), unknown("/x/b.png")]).unwrap();
        assert_eq!(st, vec![ThumbState::Missing, ThumbState::Missing]);
        let mut done_seq = 0;
        for _ in 0..=IO_RETRIES {
            let (g, token, it, phase) = take(&sched);
            assert_eq!(it.path, "/x/a.png");
            if let Some((_, s)) = finish_job(&sched.inner, g, token, &it, charge(&it), phase, JobResult::Done(Outcome::Unreadable)) {
                done_seq = s;
            }
            sched.inner.state.lock().unwrap().jobs[0].not_before = None;
        }
        assert!(done_seq > seq1, "the result came after the first listing");
        // The size check sends a new listing: a stays failed, it is not shown as loading.
        let (seq2, st) = sched.set_items(gen, vec![unknown("/x/a.png"), unknown("/x/b.png")]).unwrap();
        assert_eq!(st, vec![ThumbState::Failed, ThumbState::Missing]);
        assert!(seq2 > done_seq);
        assert!(sched.set_items(gen + 1, vec![]).is_none());
        std::fs::remove_dir_all(d).ok();
    }

    /// Free worker slots are not given to videos while photos are still unfinished,
    /// even when those photos can't start right now.
    #[test]
    fn videos_wait_for_every_photo() {
        let (sched, d) = manual("videowait");
        let gen = sched.begin("/x");
        sched.set_network(gen, true); // 2 off-screen whole-file reads at a time
        sched.set_visible(gen, 0, 0);
        let mut list: Vec<Item> = (0..4).map(|i| item(&format!("/x/p{i}.png"), 10, 1)).collect();
        list.push(item("/x/v.mov", 10, 1));
        sched.set_items(gen, list);
        // Photos until the two whole-file slots are full.
        let mut running = Vec::new();
        loop {
            let next = pick(&sched.inner.state.lock().unwrap());
            if next.is_none() {
                break;
            }
            let t = take(&sched);
            assert_eq!(t.2.kind, Kind::Other);
            running.push(t);
        }
        assert_eq!(running.len(), 2);
        // The other photos wait for a slot: the video must not take the free workers.
        let (r, l) = {
            let s = sched.inner.state.lock().unwrap();
            (s.running, s.limit)
        };
        assert!(r < l);
        for (g, token, it, phase) in running {
            finish_job(&sched.inner, g, token, &it, charge(&it), phase, JobResult::Done(Outcome::Thumb(vec![1])));
        }
        let (g, token, it, phase) = take(&sched);
        assert_eq!(it.kind, Kind::Other);
        let (g2, token2, it2, phase2) = take(&sched);
        assert_eq!(it2.path, "/x/p3.png");
        finish_job(&sched.inner, g2, token2, &it2, charge(&it2), phase2, JobResult::Done(Outcome::Thumb(vec![1])));
        // Last photo (p2) fails and waits for a retry.
        // A photo waiting for a retry still holds the videos back.
        finish_job(&sched.inner, g, token, &it, charge(&it), phase, JobResult::Done(Outcome::Unreadable));
        assert!(pick(&sched.inner.state.lock().unwrap()).is_none());
        let mut s = sched.inner.state.lock().unwrap();
        let k = s.index["/x/p2.png"];
        s.jobs[k].st = JobState::Done; // given up
        let i = pick(&s).expect("now the video");
        assert_eq!(s.jobs[i].item.kind, Kind::Video);
        drop(s);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn panicking_job_counts_as_broken() {
        let r = guarded(|| panic!("decoder bug"));
        assert!(matches!(r, JobResult::Done(Outcome::Broken)));
    }

    /// A result for an older version of a file (listing changed meanwhile) is ignored.
    #[test]
    fn stale_result_does_not_finish_new_job() {
        let (sched, d) = manual("stale");
        let gen = sched.begin("/x");
        sched.set_items(gen, vec![item("/x/a.png", 100, 1)]);
        let (g, token, it, phase) = take(&sched);
        // New listing: the file changed size.
        sched.set_items(gen, vec![item("/x/a.png", 200, 2)]);
        let out = finish_job(&sched.inner, g, token, &it, charge(&it), phase, JobResult::Done(Outcome::Thumb(vec![1])));
        assert!(out.is_none(), "old result must not be stored");
        assert_eq!(job_state(&sched, "/x/a.png"), (JobState::Pending, ThumbState::Missing));
        let (_, _, it2, _) = take(&sched);
        assert_eq!((it2.size, it2.mtime), (Some(200), Some(2)));
        std::fs::remove_dir_all(d).ok();
    }

    /// "Cannot decode this file" is remembered; "this computer cannot decode it now"
    /// (e.g. a Windows codec missing or failing) is not, so it is tried again later
    /// and does not count as done in the folder mark.
    #[test]
    fn decoder_trouble_is_not_remembered() {
        let (sched, d) = manual("unavailable");
        let gen = sched.begin("/x");
        let (tx, rx) = mpsc::channel();
        for (name, outcome) in [("/x/broken.heic", Outcome::Broken), ("/x/later.heic", Outcome::Unavailable)] {
            tx.send(Finished { gen, dir: "/x".into(), item: item(name, 10, 1), outcome, seq: 1, video: None, taken: None }).unwrap();
        }
        drop(tx);
        let seen = std::sync::Mutex::new(Vec::new());
        writer(sched.inner.clone(), rx, |u| seen.lock().unwrap().extend(u.items.into_iter().map(|t| (t.path, t.state))));
        let rows = sched.inner.cache.states_for_dir("/x");
        assert_eq!(rows.get("/x/broken.heic"), Some(&(10, 1, false)));
        assert_eq!(rows.get("/x/later.heic"), None);
        // Both are shown as "no thumbnail" for now.
        let seen = seen.into_inner().unwrap();
        assert!(seen.iter().all(|(_, st)| *st == ThumbState::Failed) && seen.len() == 2);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn skipped_for_lack_of_a_decoder_is_not_broken() {
        assert!(matches!(skip_outcome(true), Outcome::Broken));
        assert!(matches!(skip_outcome(false), Outcome::Unavailable));
    }

    /// Windows: a HEIC job queued while the check ran, run after it found no working
    /// decoder (the CI runner's case), ends as Unavailable and is not stored.
    #[cfg(windows)]
    #[test]
    fn heic_after_a_failed_check_is_not_remembered() {
        crate::wic::wait();
        if thumb::supported(Kind::Heic) {
            eprintln!("this Windows decodes HEIC; nothing to check");
            return;
        }
        let d = tmp("heic-unavail");
        let path = d.join("a.heic");
        std::fs::write(&path, crate::heif::tests::PROBE).unwrap();
        let it = item(path.to_str().unwrap(), crate::heif::tests::PROBE.len() as u64, 1);
        assert!(thumb::ready(Kind::Heic));
        let r = run_job(&it, Phase::Fast, Arc::new(AtomicBool::new(false)), &|_, _| {}, &std::cell::Cell::new(None), &std::cell::Cell::new(None));
        assert!(matches!(r, JobResult::Done(Outcome::Unavailable)));
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn network_errors_are_retried_then_given_up() {
        let (sched, d) = manual("retry");
        let gen = sched.begin("/x");
        sched.set_items(gen, vec![item("/x/a.png", 10, 1)]);
        for attempt in 0..=IO_RETRIES {
            let (g, token, it, phase) = take(&sched);
            let out = finish_job(&sched.inner, g, token, &it, charge(&it), phase, JobResult::Done(Outcome::Unreadable));
            if attempt < IO_RETRIES {
                assert!(out.is_none());
                assert_eq!(job_state(&sched, "/x/a.png").0, JobState::Pending);
                // Not picked again before its retry time...
                assert!(pick(&sched.inner.state.lock().unwrap()).is_none());
                // ...pretend the time has come.
                let mut s = sched.inner.state.lock().unwrap();
                s.jobs[0].not_before = Some(Instant::now() - Duration::from_millis(1));
            } else {
                assert!(matches!(out, Some((Outcome::Unreadable, _))));
                assert_eq!(job_state(&sched, "/x/a.png"), (JobState::Done, ThumbState::Failed));
            }
        }
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn whole_file_reads_respect_memory_budget() {
        let (sched, d) = manual("budget");
        let gen = sched.begin("/x");
        sched.set_network(gen, false);
        let big = 140 * 1024 * 1024; // below MAX_FULL_READ, but three of them exceed the budget
        assert!(big <= crate::reader::MAX_FULL_READ && 3 * big > SLOW_BYTES_BUDGET);
        let names = ["/x/a.png", "/x/b.png", "/x/c.png"];
        let mut list: Vec<Item> = names.iter().map(|n| item(n, big, 1)).collect();
        list.push(item("/x/small.png", 10, 1));
        sched.set_items(gen, list);
        assert_eq!(take(&sched).2.path, "/x/a.png");
        assert_eq!(take(&sched).2.path, "/x/b.png");
        // c would push memory over the budget while a and b are held; the small one may go.
        assert_eq!(take(&sched).2.path, "/x/small.png");
        assert!(pick(&sched.inner.state.lock().unwrap()).is_none());
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn switching_folder_cancels_reads_and_listing() {
        let (sched, d) = manual("cancel");
        let g1 = sched.begin("/x");
        sched.set_items(g1, vec![item("/x/a.png", 10, 1)]);
        let flag = sched.cancel_flag(g1).unwrap();
        let (g, token, it, phase) = take(&sched);
        let g2 = sched.begin("/y");
        assert!(flag.load(Ordering::Relaxed), "old reads/listing see the cancel");
        assert!(sched.cancel_flag(g1).is_none());
        assert!(!sched.cancel_flag(g2).unwrap().load(Ordering::Relaxed));
        // The interrupted job of the old folder just goes away and frees its slot.
        assert!(finish_job(&sched.inner, g, token, &it, charge(&it), phase, JobResult::Cancelled).is_none());
        assert_eq!(sched.inner.state.lock().unwrap().running, 0);
        // A real read stops with Interrupted.
        let f = d.join("f.bin");
        std::fs::write(&f, vec![0u8; 4 << 20]).unwrap();
        assert_eq!(Source::open(&f, flag.clone()).err().unwrap().kind(), std::io::ErrorKind::Interrupted);
        let late = Arc::new(AtomicBool::new(false));
        let mut src = Source::open(&f, late.clone()).unwrap();
        late.store(true, Ordering::Relaxed);
        assert_eq!(src.read_all().unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(src.bytes_read, 0);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn unsupported_or_huge_files_are_not_read() {
        let (sched, d) = manual("skip");
        let gen = sched.begin("/x");
        let huge = crate::reader::MAX_FULL_READ + 1;
        sched.set_items(gen, vec![item("/x/huge.png", huge, 1), item("/x/p.heic", 10, 1)]);
        assert_eq!(job_state(&sched, "/x/huge.png"), (JobState::Done, ThumbState::Failed));
        let heic = job_state(&sched, "/x/p.heic");
        if cfg!(target_os = "macos") {
            assert_eq!(heic.0, JobState::Pending);
        } else {
            assert_eq!(heic, (JobState::Done, ThumbState::Failed));
        }
        std::fs::remove_dir_all(d).ok();
    }
}
