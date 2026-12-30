//! Moving files for real, without ever replacing one that is already there.
//!
//! The files given together (a photo, its Live Photo video, its `.AAE`) stay
//! together: either all are moved, or none is, or the caller is told exactly what
//! is where (`Moved`). At no moment is there less than one whole copy of a file.
//!
//! - Same drive: renamed with the system's "fail if the name is taken" call
//!   (`renamex_np(RENAME_EXCL)`, `MoveFileExW` without "replace").
//! - Drives that have no such call (on a Mac: network shares and exFAT, which is
//!   what a disk on a router is): the name is taken first by creating an empty file
//!   that must not exist yet (the server decides, so nobody else can get the name),
//!   and only that empty file is replaced.
//! - Another drive: copied under a temporary name, read back and compared byte by
//!   byte, given its name (as above), and only then is the original removed.
//!
//! Copying (`copy_new`) is the same as moving to another drive, without the last step.
//!
//! Anything half done is written down first (`Journal`), so what a crash or a pulled
//! cable leaves behind is cleaned up later, and nothing else ever is.

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// What a file looked like: enough to notice that it is not the same any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Stamp {
    pub size: u64,
    /// ms since 1970
    pub mtime: i64,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub from: PathBuf,
    pub to: PathBuf,
    pub stamp: Stamp,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// The file is not there any more.
    Gone(PathBuf),
    /// Not the file it was (size or time), or not a plain file.
    Changed(PathBuf),
    /// A file of that name is already at the destination.
    Exists(PathBuf),
    /// The copy is not the same as the original.
    Differs(PathBuf),
    /// No space left (or the quota is used up).
    Full(PathBuf),
    /// Larger than a file can be on that drive (FAT: 4 GB).
    TooBig(PathBuf),
    /// That drive cannot keep the date of this file.
    Date(PathBuf),
    Cancelled,
    Io(PathBuf, String),
}

fn io_fail(p: &Path, e: io::Error) -> Fail {
    if e.kind() == io::ErrorKind::Interrupted {
        return Fail::Cancelled;
    }
    if matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded) {
        return Fail::Full(p.to_path_buf());
    }
    Fail::Io(p.to_path_buf(), e.to_string())
}

/// How it ended. The numbers are places in the list given.
#[derive(Debug, PartialEq)]
pub enum Moved {
    /// All moved (and what they look like now).
    Done(Vec<Stamp>),
    /// All are at the destination, whole; these originals could not be removed, so
    /// they are in both places.
    AlsoAtSource(Vec<Stamp>, Vec<usize>, Fail),
    /// Nothing moved: everything is where it was.
    Unchanged(Fail),
    /// It failed in the middle and could not be taken back: these are at the
    /// destination, the others where they were.
    Split(Vec<usize>, Fail),
}

/// Where the work is: for progress, cancelling, and for the tests to make a step fail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Rename(usize),
    /// The name is taken by our empty file; about to replace that one.
    Reserved,
    /// Taking back what was already moved.
    Back(usize),
    /// Bytes copied (or compared) of file n.
    Copy(usize, u64),
    Compare(usize, u64),
    Publish(usize),
    Unlink(usize),
}

pub trait Watch {
    /// `Interrupted`: cancelled by the user.
    fn at(&self, step: Step) -> io::Result<()>;
    /// Tests: behave as if on another drive / one without an exclusive rename.
    fn other_drive(&self) -> bool {
        false
    }
    fn no_exclusive(&self) -> bool {
        false
    }
    /// The plain rename. Tests: a drive that does it and then answers something else.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
}

// ---------------------------------------------------------------- journal

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
enum Left {
    /// a copy not finished
    Temp(PathBuf),
    /// an empty file holding the name `at` for `from` (of `size` bytes)
    Name { at: PathBuf, from: PathBuf, size: u64 },
}

/// What is half done right now, kept on the local disk. Should the app be open twice,
/// both have the same one: only the one holding `alone` may move and clean up.
pub struct Journal {
    file: PathBuf,
    left: Mutex<Vec<Left>>,
}

/// Held while working; the system lets go of it, however the app ends.
pub struct Alone(#[allow(dead_code)] Option<File>);

const TEMP_PREFIX: &str = ".ponponthumbs-";
const TEMP_SUFFIX: &str = ".partial";

impl Journal {
    pub fn open(file: PathBuf) -> Self {
        let left = Self::read(&file).unwrap_or_default();
        Self { file, left: Mutex::new(left) }
    }
    fn read(file: &Path) -> Option<Vec<Left>> {
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    /// None: another running app is at work.
    pub fn alone(&self) -> Option<Alone> {
        let _ = self.file.parent().map(std::fs::create_dir_all);
        // (If there can be no such file, neither can the journal: nothing is made then.)
        let lock = File::options().create(true).truncate(false).write(true).open(self.file.with_extension("lock")).ok();
        if let Some(Err(std::fs::TryLockError::WouldBlock)) = lock.as_ref().map(File::try_lock) {
            return None;
        }
        // What the other one left there.
        if let Some(left) = Self::read(&self.file) {
            *self.left.lock().unwrap() = left;
        }
        Some(Alone(lock))
    }

    fn write(&self, left: &[Left]) -> io::Result<()> {
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d)?;
        }
        let new = self.file.with_extension("new");
        let mut f = File::create(&new)?;
        f.write_all(&serde_json::to_vec(left)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&new, &self.file)
    }

    /// Written before the thing itself is made: if this fails, it is not made.
    fn add(&self, l: Left) -> io::Result<()> {
        let mut left = self.left.lock().unwrap();
        left.push(l);
        self.write(&left).inspect_err(|_| {
            left.pop();
        })
    }

    fn done(&self, l: &Left) {
        let mut left = self.left.lock().unwrap();
        left.retain(|x| x != l);
        let _ = self.write(&left);
    }

    /// Removes what an earlier run left behind. Only files this app made: a
    /// temporary copy by its name, a name holder only while it is empty (and, for a
    /// photo that is itself empty, still in its old place). Drives not connected
    /// now: later.
    pub fn sweep(&self) {
        let list = self.left.lock().unwrap().clone();
        for l in list.into_iter().rev() {
            let finished = match &l {
                Left::Temp(p) => is_temp(p) && remove_if(p, |_| true),
                Left::Name { at, size: 1.., .. } => remove_holder(at),
                Left::Name { at, from, .. } => match stamp(from) {
                    Ok(_) => remove_holder(at),
                    Err(_) => from.parent().is_some_and(Path::is_dir),
                },
            };
            if finished {
                self.done(&l);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.left.lock().unwrap().is_empty()
    }
}

pub fn is_temp(p: &Path) -> bool {
    p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n.starts_with(TEMP_PREFIX) && n.ends_with(TEMP_SUFFIX)
    })
}

/// True: the file is not there any more, or is not ours to remove. False: not known
/// (its folder cannot be reached) or could not be removed.
fn remove_if(p: &Path, ours: impl Fn(&Stamp) -> bool) -> bool {
    if !p.parent().is_some_and(Path::is_dir) {
        return false;
    }
    match stamp(p) {
        Err(Fail::Gone(_)) | Err(Fail::Changed(_)) => true,
        Err(_) => false,
        Ok(s) if !ours(&s) => true,
        Ok(_) => std::fs::remove_file(p).is_ok(),
    }
}

// ---------------------------------------------------------------- pieces

/// The file as it is now. Links and folders are not plain files: `Changed`.
pub fn stamp(p: &Path) -> Result<Stamp, Fail> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_file() => Ok(Stamp { size: m.len(), mtime: crate::listing::system_time_ms(m.modified()) }),
        Ok(_) => Err(Fail::Changed(p.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Fail::Gone(p.to_path_buf())),
        Err(e) => Err(io_fail(p, e)),
    }
}

/// Still the file it was?
pub fn same(p: &Path, was: Stamp) -> Result<(), Fail> {
    if stamp(p)? == was {
        Ok(())
    } else {
        Err(Fail::Changed(p.to_path_buf()))
    }
}

/// Is the name free? (A link that leads nowhere takes it too.)
pub fn free(p: &Path) -> Result<(), Fail> {
    match std::fs::symlink_metadata(p) {
        Ok(_) => Err(Fail::Exists(p.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_fail(p, e)),
    }
}

enum Renamed {
    Ok,
    /// The two are on different drives.
    OtherDrive,
    Fail(Fail),
}

/// Gives `from` the name `to`, only if nothing has that name.
fn rename_new(from: &Path, to: &Path, j: &Journal, w: &dyn Watch) -> Renamed {
    if !w.no_exclusive() {
        match sys::rename_exclusive(from, to) {
            Ok(()) => return Renamed::Ok,
            Err(sys::No::Exists) => return Renamed::Fail(Fail::Exists(to.to_path_buf())),
            Err(sys::No::OtherDrive) => return Renamed::OtherDrive,
            Err(sys::No::Unsupported) => {}
            Err(sys::No::Io(e)) => {
                return match stamp(from) {
                    // (nothing had the name `to` before, so what is there now is it)
                    Err(Fail::Gone(_)) if stamp(to).is_ok() => Renamed::Ok,
                    _ => Renamed::Fail(io_fail(from, e)),
                };
            }
        }
    }
    // Take the name with an empty file. `create_new` fails if there is any file.
    let size = match stamp(from) {
        Ok(s) => s.size,
        Err(e) => return Renamed::Fail(e),
    };
    let holder = Left::Name { at: to.to_path_buf(), from: from.to_path_buf(), size };
    if let Err(e) = j.add(holder.clone()) {
        return Renamed::Fail(io_fail(to, e));
    }
    let result = (|| {
        match OpenOptions::new().write(true).create_new(true).open(to) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Renamed::Fail(Fail::Exists(to.to_path_buf())),
            Err(e) => return Renamed::Fail(io_fail(to, e)),
        }
        let give_up = |r: Renamed| {
            // Only our empty file, and only while the photo is still in its place.
            if stamp(from).is_ok() {
                remove_holder(to);
            }
            r
        };
        if let Err(e) = w.at(Step::Reserved) {
            return give_up(Renamed::Fail(io_fail(to, e)));
        }
        match stamp(to) {
            Ok(s) if s.size == 0 => {}
            // Someone wrote into it meanwhile: theirs now.
            _ => return Renamed::Fail(Fail::Exists(to.to_path_buf())),
        }
        match w.rename(from, to) {
            Ok(()) => Renamed::Ok,
            Err(e) if sys::is_other_drive(&e) => give_up(Renamed::OtherDrive),
            Err(e) if matches!(stamp(from), Err(Fail::Gone(_))) => {
                // Gone from its old place. Either the call was carried out although it
                // reported an error (the connection broke, say), or someone else took
                // the photo away and what has the new name is still our empty file.
                // "Not found" does not tell them apart: after a lost answer a Mac asks
                // the server a second time, and by then the old name is gone.
                let holder = size > 0 && is_empty_now(to);
                if !holder && stamp(to).is_ok_and(|s| s.size == size) {
                    return Renamed::Ok;
                }
                // Removed only if the drive itself said that there was nothing to
                // rename; else `sweep` looks again later.
                if holder && e.kind() == io::ErrorKind::NotFound {
                    remove_holder(to);
                }
                Renamed::Fail(if e.kind() == io::ErrorKind::NotFound { Fail::Gone(from.to_path_buf()) } else { io_fail(from, e) })
            }
            Err(e) => give_up(Renamed::Fail(io_fail(from, e))),
        }
    })();
    // (Kept if the empty file may still be there, for `sweep`.)
    let still = !matches!(result, Renamed::Ok | Renamed::Fail(Fail::Exists(_))) && !matches!(stamp(to), Err(Fail::Gone(_)));
    if !still {
        j.done(&holder);
    }
    result
}

/// Read from the file itself: right after a broken connection the size known here may
/// be an old one.
fn is_empty_now(p: &Path) -> bool {
    File::open(p).and_then(|mut f| f.read(&mut [0u8; 1])).is_ok_and(|n| n == 0)
}

/// Our empty file, only if nothing is in it.
fn remove_holder(p: &Path) -> bool {
    remove_if(p, |s| s.size == 0 && is_empty_now(p))
}

/// The file is gone, and its folder is there to say so (not just a drive away).
fn surely_gone(p: &Path) -> bool {
    matches!(stamp(p), Err(Fail::Gone(_))) && p.parent().is_some_and(Path::is_dir)
}

/// On some drives (FAT on a Mac) a new name also means a new date: put back.
fn keep_time(p: &Path, was: Stamp, original: &std::fs::Metadata) {
    if stamp(p).is_ok_and(|s| (s.mtime - was.mtime).abs() > TIME_STEP_MS) {
        if let Ok(f) = OpenOptions::new().write(true).open(p) {
            let _ = sys::set_times(&f, original);
        }
    }
}

fn temp_path(dir: &Path) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    dir.join(format!("{TEMP_PREFIX}{t:x}-{:x}-{:x}{TEMP_SUFFIX}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
}

const CHUNK: usize = 1024 * 1024;

fn fill(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// File times on simple drives are kept in steps (FAT: 2 seconds).
const TIME_STEP_MS: i64 = 2000;

/// Reads both from their drives: how many bytes they have, if they are the same.
pub fn equal(k: usize, one: &Path, other: &Path, w: &dyn Watch) -> Result<Option<u64>, Fail> {
    let (err_a, err_b) = (|e| io_fail(one, e), |e| io_fail(other, e));
    let mut a = File::open(one).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Fail::Gone(one.to_path_buf()),
        _ => err_a(e),
    })?;
    let mut b = File::open(other).map_err(err_b)?;
    sys::uncached(&a);
    sys::uncached(&b);
    let (mut x_buf, mut y_buf) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    let mut n = 0u64;
    loop {
        w.at(Step::Compare(k, n)).map_err(err_b)?;
        let x = fill(&mut a, &mut x_buf).map_err(err_a)?;
        let y = fill(&mut b, &mut y_buf).map_err(err_b)?;
        if x_buf[..x] != y_buf[..y] {
            return Ok(None);
        }
        n += x as u64;
        if x == 0 {
            return Ok(Some(n));
        }
    }
}

/// As good as the same date, on whatever drive.
pub fn same_time(a: Stamp, b: Stamp) -> bool {
    (a.mtime - b.mtime).abs() <= TIME_STEP_MS
}

/// One that every drive can keep.
fn ordinary_date() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
}

/// Copies `it` to `temp`, compares, and gives the copy the original's times.
fn copy_checked(k: usize, it: &Item, temp: &Path, w: &dyn Watch) -> Result<Stamp, Fail> {
    let src_err = |e| io_fail(&it.from, e);
    let dst_err = |e| io_fail(temp, e);
    let mut src = File::open(&it.from).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Fail::Gone(it.from.clone()),
        _ => src_err(e),
    })?;
    sys::uncached(&src);
    let meta = src.metadata().map_err(src_err)?;
    if (Stamp { size: meta.len(), mtime: crate::listing::system_time_ms(meta.modified()) }) != it.stamp {
        return Err(Fail::Changed(it.from.clone()));
    }
    let mut dst = OpenOptions::new().write(true).create_new(true).open(temp).map_err(dst_err)?;
    sys::uncached(&dst);
    let mut buf = vec![0u8; CHUNK];
    let mut n = 0u64;
    loop {
        w.at(Step::Copy(k, n)).map_err(dst_err)?;
        let got = fill(&mut src, &mut buf).map_err(src_err)?;
        if got == 0 {
            break;
        }
        dst.write_all(&buf[..got]).map_err(|e| match e.kind() {
            io::ErrorKind::FileTooLarge => Fail::TooBig(it.from.clone()),
            _ => dst_err(e),
        })?;
        n += got as u64;
    }
    sys::extras(&src, &dst);
    // (Some dates cannot be kept everywhere, e.g. before 1980 on FAT: this file's trouble.
    // If an ordinary date fails as well, it is not the date: the drive went away, say.)
    sys::set_times(&dst, &meta).map_err(|e| match dst.set_modified(ordinary_date()) {
        Ok(()) => Fail::Date(it.from.clone()),
        Err(_) => io_fail(temp, e),
    })?;
    sys::sync(&dst).map_err(dst_err)?;
    drop(dst);
    drop(src);

    // Both read again, from the drives.
    let Some(n) = equal(k, &it.from, temp, w)? else { return Err(Fail::Differs(it.from.clone())) };
    if n != it.stamp.size {
        return Err(Fail::Changed(it.from.clone()));
    }
    same(&it.from, it.stamp)?;
    let mut s = stamp(temp)?;
    if (s.mtime - it.stamp.mtime).abs() > TIME_STEP_MS {
        // (some servers set the time once more when the file is closed)
        let f = OpenOptions::new().write(true).open(temp).map_err(dst_err)?;
        sys::set_times(&f, &meta).map_err(dst_err)?;
        drop(f);
        s = stamp(temp)?;
    }
    if (s.mtime - it.stamp.mtime).abs() > TIME_STEP_MS {
        return Err(Fail::Date(it.from.clone()));
    }
    Ok(s)
}

// ---------------------------------------------------------------- moving

/// Moves all of `items`, or none (see `Moved`).
pub fn move_all(items: &[Item], j: &Journal, w: &dyn Watch) -> Moved {
    for it in items {
        if let Err(e) = same(&it.from, it.stamp).and_then(|_| free(&it.to)) {
            return Moved::Unchanged(e);
        }
    }
    for (k, it) in items.iter().enumerate() {
        let r = match w.at(Step::Rename(k)).map_err(|e| io_fail(&it.from, e)).and_then(|_| same(&it.from, it.stamp)) {
            Err(e) => Renamed::Fail(e),
            Ok(()) if w.other_drive() => Renamed::OtherDrive,
            Ok(()) => {
                let meta = std::fs::metadata(&it.from);
                let r = rename_new(&it.from, &it.to, j, w);
                if let (Renamed::Ok, Ok(m)) = (&r, meta) {
                    keep_time(&it.to, it.stamp, &m);
                }
                r
            }
        };
        match r {
            Renamed::Ok => {}
            Renamed::OtherDrive if k == 0 => return copy_all(items, j, w),
            Renamed::OtherDrive => return take_back(items, k, Fail::Io(it.to.clone(), "other drive".into()), j, w),
            Renamed::Fail(e) => return take_back(items, k, e, j, w),
        }
    }
    Moved::Done(items.iter().map(|it| stamp(&it.to).unwrap_or(it.stamp)).collect())
}

/// The first `n` were renamed, the next one failed: back they go, never over a file.
fn take_back(items: &[Item], n: usize, why: Fail, j: &Journal, w: &dyn Watch) -> Moved {
    let mut stay = Vec::new();
    for (k, it) in items.iter().enumerate().take(n) {
        let meta = std::fs::metadata(&it.to);
        if w.at(Step::Back(k)).is_err() || !matches!(rename_new(&it.to, &it.from, j, w), Renamed::Ok) {
            stay.push(k);
        } else if let Ok(m) = meta {
            keep_time(&it.from, it.stamp, &m);
        }
    }
    if stay.is_empty() {
        Moved::Unchanged(why)
    } else {
        Moved::Split(stay, why)
    }
}

/// Copies all of `items`, or none; the originals are only read. Whole, compared, with
/// their dates, and never over a file that is there. `Err`: `Unchanged` (nothing was
/// left at the destination), or `Split` (copies that stay because their original went
/// away meanwhile).
pub fn copy_new(items: &[Item], j: &Journal, w: &dyn Watch) -> Result<Vec<Stamp>, Moved> {
    for it in items {
        same(&it.from, it.stamp).and_then(|_| free(&it.to)).map_err(Moved::Unchanged)?;
    }
    let stamps = copies(items, j, w)?;
    for it in items {
        lock_as_original(it);
    }
    Ok(stamps)
}

/// Read-only as the original is.
fn lock_as_original(it: &Item) {
    if std::fs::metadata(&it.from).is_ok_and(|m| m.permissions().readonly()) {
        lock(&it.to);
    }
}
fn lock(p: &Path) {
    if let Ok(m) = std::fs::metadata(p) {
        let mut r = m.permissions();
        r.set_readonly(true);
        let _ = std::fs::set_permissions(p, r);
    }
}

fn copy_all(items: &[Item], j: &Journal, w: &dyn Watch) -> Moved {
    let stamps = match copies(items, j, w) {
        Ok(s) => s,
        Err(m) => return m,
    };
    // 3. The originals go, now that every copy is in place.
    let mut left = Vec::new();
    let mut why = None;
    for (k, it) in items.iter().enumerate() {
        let locked = std::fs::metadata(&it.from).is_ok_and(|m| m.permissions().readonly());
        let r = w.at(Step::Unlink(k)).map_err(|e| io_fail(&it.from, e)).and_then(|_| match same(&it.from, it.stamp) {
            Err(Fail::Gone(_)) => Ok(()),
            Err(e) => Err(e),
            // (The copy must still be there, too.)
            Ok(()) => same(&it.to, stamps[k]).and_then(|_| match std::fs::remove_file(&it.from) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(io_fail(&it.from, e)),
                _ => Ok(()),
            }),
        });
        let Err(e) = r else {
            // Read-only as the original was. (Last: until now it may have to be removed.)
            if locked {
                lock(&it.to);
            }
            continue;
        };
        // None removed yet: undone as a whole, if the originals are surely there.
        if k == 0 && items.iter().all(|it| stamp(&it.from).is_ok()) {
            let copies = items.iter().zip(&stamps);
            if copies.filter(|(it, s)| !remove_if(&it.to, |now| now == *s)).count() == 0 {
                return Moved::Unchanged(e);
            }
        }
        left.push(k);
        why.get_or_insert(e);
        if k == 0 {
            // (the originals stay together)
            left = (0..items.len()).filter(|&k| !surely_gone(&items[k].from)).collect();
            break;
        }
    }
    match why {
        None => Moved::Done(stamps),
        Some(e) => Moved::AlsoAtSource(stamps, left, e),
    }
}

/// The copies, at their places; the originals untouched.
fn copies(items: &[Item], j: &Journal, w: &dyn Watch) -> Result<Vec<Stamp>, Moved> {
    // 1. Whole, compared copies of all of them, under temporary names.
    let mut temps: Vec<(Left, PathBuf, Stamp)> = Vec::new();
    let drop_temps = |temps: &[(Left, PathBuf, Stamp)]| {
        for (l, p, _) in temps {
            if remove_if(p, |_| true) {
                j.done(l);
            }
        }
    };
    for (k, it) in items.iter().enumerate() {
        let temp = temp_path(it.to.parent().unwrap_or(Path::new("")));
        let l = Left::Temp(temp.clone());
        if let Err(e) = j.add(l.clone()) {
            drop_temps(&temps);
            return Err(Moved::Unchanged(io_fail(&temp, e)));
        }
        let r = copy_checked(k, it, &temp, w);
        temps.push((l, temp, *r.as_ref().unwrap_or(&it.stamp)));
        if let Err(e) = r {
            drop_temps(&temps);
            return Err(Moved::Unchanged(e));
        }
    }
    // 2. Their names. The originals are still all there.
    let mut stamps = Vec::new();
    // Removes our copies again (only while they are what we put there), except where
    // someone else took the original away meanwhile: the copy may be the last one.
    let unpublish = |stamps: &[Stamp], why: Fail| {
        let stay: Vec<usize> = (0..stamps.len()).filter(|&k| surely_gone(&items[k].from)).collect();
        for k in (0..stamps.len()).filter(|k| !stay.contains(k)) {
            remove_if(&items[k].to, |s| *s == stamps[k]);
        }
        if stay.is_empty() {
            Moved::Unchanged(why)
        } else {
            Moved::Split(stay, why)
        }
    };
    for (k, it) in items.iter().enumerate() {
        let r = match w.at(Step::Publish(k)) {
            Err(e) => Renamed::Fail(io_fail(&it.to, e)),
            Ok(()) => rename_new(&temps[k].1, &it.to, j, w),
        };
        let why = match r {
            Renamed::Ok => match stamp(&it.from).and_then(|_| std::fs::metadata(&it.from).map_err(|e| io_fail(&it.from, e))).and_then(|m| {
                keep_time(&it.to, it.stamp, &m);
                stamp(&it.to)
            }) {
                Ok(s) if s.size == it.stamp.size => {
                    j.done(&temps[k].0);
                    stamps.push(s);
                    continue;
                }
                Ok(_) => Fail::Differs(it.to.clone()),
                Err(e) => {
                    // At its place, but a drive (or the original) went away.
                    j.done(&temps[k].0);
                    stamps.push(temps[k].2);
                    drop_temps(&temps[k + 1..]);
                    return Err(unpublish(&stamps, e));
                }
            },
            Renamed::OtherDrive => Fail::Io(it.to.clone(), "other drive".into()),
            Renamed::Fail(e) => e,
        };
        drop_temps(&temps);
        return Err(unpublish(&stamps, why));
    }
    for it in items {
        sys::sync_dir(it.to.parent());
    }
    Ok(stamps)
}

/// Can a small file with a date be put into this folder (and be taken away again)?
/// To tell trouble with one photo from trouble with the place it is copied to.
pub fn can_write(dir: &Path, j: &Journal) -> bool {
    let p = temp_path(dir);
    let l = Left::Temp(p.clone());
    if j.add(l.clone()).is_err() {
        return false;
    }
    let ok = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&p)?;
        f.write_all(b"PonPonThumbs")?;
        f.set_modified(ordinary_date())?;
        sys::sync(&f)
    })()
    .is_ok()
        && stamp(&p).is_ok_and(|s| (s.mtime - 1_700_000_000_000).abs() <= TIME_STEP_MS);
    if remove_if(&p, |_| true) {
        j.done(&l);
    }
    ok
}

// ---------------------------------------------------------------- system calls

/// Free space on the drive of this folder, for this user. None: not known.
pub fn free_space(dir: &Path) -> Option<u64> {
    sys::free_space(dir)
}

mod sys {
    use super::*;

    #[cfg(target_os = "macos")]
    pub fn free_space(dir: &Path) -> Option<u64> {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        (unsafe { libc::statfs(c.as_ptr(), &mut fs) } == 0).then(|| fs.f_bavail.saturating_mul(fs.f_bsize as u64))
    }
    #[cfg(windows)]
    pub fn free_space(dir: &Path) -> Option<u64> {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        // (a share has to end in a backslash)
        let w = crate::trash::wide(&dir.join(""));
        let mut free = 0u64;
        unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.ok()?;
        Some(free)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn free_space(_: &Path) -> Option<u64> {
        None
    }

    pub enum No {
        Exists,
        OtherDrive,
        Unsupported,
        Io(io::Error),
    }

    #[cfg(unix)]
    pub fn is_other_drive(e: &io::Error) -> bool {
        e.raw_os_error() == Some(libc::EXDEV)
    }
    #[cfg(windows)]
    pub fn is_other_drive(e: &io::Error) -> bool {
        e.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }

    #[cfg(target_os = "macos")]
    pub fn rename_exclusive(from: &Path, to: &Path) -> Result<(), No> {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|e| No::Io(e.into()));
        let (a, b) = (c(from)?, c(to)?);
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        Err(match e.raw_os_error() {
            Some(libc::EEXIST) => No::Exists,
            Some(libc::EXDEV) => No::OtherDrive,
            Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOSYS | libc::EINVAL) => No::Unsupported,
            _ => No::Io(e),
        })
    }

    #[cfg(windows)]
    pub fn rename_exclusive(from: &Path, to: &Path) -> Result<(), No> {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        let (a, b) = (crate::trash::wide(from), crate::trash::wide(to));
        // Neither "replace" nor "copy if on another drive": both are refused.
        if unsafe { MoveFileExW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()), MOVEFILE_WRITE_THROUGH) }.is_ok() {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        Err(match e.raw_os_error() {
            Some(80 | 183) => No::Exists, // ERROR_FILE_EXISTS, ERROR_ALREADY_EXISTS
            Some(17) => No::OtherDrive,
            Some(1 | 50) => No::Unsupported, // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED
            _ => No::Io(e),
        })
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn rename_exclusive(_: &Path, _: &Path) -> Result<(), No> {
        Err(No::Unsupported)
    }

    /// Reads and writes go to the drive, not to a copy in memory (so that comparing
    /// compares what is on the drive).
    pub fn uncached(_f: &File) {
        #[cfg(target_os = "macos")]
        unsafe {
            use std::os::fd::AsRawFd;
            libc::fcntl(_f.as_raw_fd(), libc::F_NOCACHE, 1);
        }
    }

    pub fn sync(f: &File) -> io::Result<()> {
        match f.sync_all() {
            // Network drives have no "flush the disk's own cache"; a plain fsync then.
            #[cfg(unix)]
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::ENOTTY | libc::EINVAL)) => {
                use std::os::fd::AsRawFd;
                match unsafe { libc::fsync(f.as_raw_fd()) } {
                    0 => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                }
            }
            r => r,
        }
    }

    pub fn sync_dir(_d: Option<&Path>) {
        #[cfg(unix)]
        if let Some(f) = _d.and_then(|d| File::open(d).ok()) {
            let _ = f.sync_all();
        }
    }

    /// Changed (and where the drive keeps it, created) as the original.
    pub fn set_times(f: &File, m: &std::fs::Metadata) -> io::Result<()> {
        let mut t = std::fs::FileTimes::new().set_modified(m.modified()?);
        if let Ok(a) = m.accessed() {
            t = t.set_accessed(a);
        }
        #[cfg(target_os = "macos")]
        use std::os::macos::fs::FileTimesExt;
        #[cfg(windows)]
        use std::os::windows::fs::FileTimesExt;
        #[cfg(any(target_os = "macos", windows))]
        if let Ok(c) = m.created() {
            if f.set_times(t.set_created(c)).is_ok() {
                return Ok(());
            }
        }
        f.set_times(t)
    }

    /// Finder tags and the like, where the drive can keep them in the file itself
    /// (elsewhere macOS would put a second, hidden `._` file next to the photo).
    #[cfg(target_os = "macos")]
    pub fn extras(src: &File, dst: &File) {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn fcopyfile(from: i32, to: i32, state: *mut std::ffi::c_void, flags: u32) -> i32;
        }
        const COPYFILE_XATTR: u32 = 1 << 2;
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(dst.as_raw_fd(), &mut fs) } != 0 {
            return;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(fs.f_fstypename.as_ptr()) };
        if matches!(name.to_bytes(), b"apfs" | b"hfs") {
            unsafe { fcopyfile(src.as_raw_fd(), dst.as_raw_fd(), std::ptr::null_mut(), COPYFILE_XATTR) };
        }
    }
    #[cfg(not(target_os = "macos"))]
    pub fn extras(_: &File, _: &File) {}
}

#[cfg(test)]
mod tests;
