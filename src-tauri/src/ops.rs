//! Moving and deleting photos: what the user is asked, and what is then done.
//!
//! Always two steps. `plan_*` looks at the files as they are now and answers what
//! would be done (shown to the user); `run` does exactly that, once, by the plan's
//! number, and only if the files are still the ones planned. The UI never names
//! files to `run`, nor can it ask for "delete for good": that is planned only where
//! there is no trash (or where the trash has just refused that very file; what goes with
//! it is still offered to the trash first).
//!
//! Everything has to be inside the folder at the top of the folder list, links
//! followed. One operation at a time.

use crate::fsmove::{self, Fail, Item, Journal, Moved, Stamp, Step, Watch};
use crate::listing::{image_kind, FileEntry, Listing};
use crate::live::{self, Role};
use crate::trash::{self, Bin, Refused};
use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod album;
pub use album::{CopyOutcome, CopyPlanOut, Looked};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Trouble {
    /// gone, changed, exists, differs, cancelled, io, away (folder not reachable),
    /// outside, same (already in that folder), kind (not a photo or video), busy,
    /// expired, no-bin (nothing deleted), nothing (nothing to undo), full (no space),
    /// too-big (for that drive), dest-away (the folder copied to)
    pub code: &'static str,
    pub names: Vec<String>,
    pub detail: String,
}

fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}
fn trouble(code: &'static str) -> Trouble {
    Trouble { code, names: vec![], detail: String::new() }
}

impl From<Fail> for Trouble {
    fn from(f: Fail) -> Self {
        let folder = |p: PathBuf| p.parent().map(Path::to_path_buf).unwrap_or(p);
        let (code, p, detail) = match f {
            // The whole folder is away (drive unplugged): not "the photo is gone".
            Fail::Gone(p) | Fail::Io(p, _) if !p.parent().is_some_and(Path::is_dir) => ("away", folder(p), String::new()),
            // (A temporary file means nothing to the user: the folder it was in.)
            Fail::Gone(p) if fsmove::is_temp(&p) => ("away", folder(p), String::new()),
            Fail::Io(p, e) if fsmove::is_temp(&p) => ("io", folder(p), e),
            Fail::Gone(p) => ("gone", p, String::new()),
            Fail::Changed(p) => ("changed", p, String::new()),
            Fail::Exists(p) => ("exists", p, String::new()),
            Fail::Differs(p) => ("differs", p, String::new()),
            Fail::Full(p) => ("full", p, String::new()),
            Fail::TooBig(p) => ("too-big", p, String::new()),
            Fail::Date(p) => ("date", p, String::new()),
            Fail::Cancelled => return trouble("cancelled"),
            Fail::Io(p, e) => ("io", p, e),
        };
        Trouble { code, names: vec![name_of(&p)], detail }
    }
}

#[derive(Serialize, Debug, PartialEq)]
pub struct PlanFile {
    pub name: String,
    pub role: Role,
}

#[derive(Serialize, Debug)]
pub struct PlanOut {
    pub id: u64,
    pub files: Vec<PlanFile>,
    /// same name, not taken along
    pub left: Vec<String>,
    /// RAW files of the same name: taken along only if the user says so (`run`)
    pub raws: Vec<String>,
    /// ...of these, those whose name is taken at the destination (moving)
    pub raws_taken: Vec<String>,
    /// Deleting: true = for good, there is no trash here.
    pub forever: bool,
    /// ...because the trash has just refused these. The others go there if it takes them.
    pub refused: Vec<String>,
}

#[derive(Clone)]
enum What {
    Move(PathBuf),
    Trash,
    /// The names the trash has just refused; none: there is no trash here.
    Forever(Vec<String>),
}
struct Plan {
    id: u64,
    what: What,
    files: Vec<(PathBuf, Role, Stamp)>,
    raws: Vec<(PathBuf, Role, Stamp)>,
}

type Files = Vec<(PathBuf, Role, Stamp)>;
/// A photo and what goes with it, the names left, and the RAW files of the same name.
struct Unit {
    files: Files,
    left: Vec<String>,
    raws: Files,
}

/// What happened, for the message to the user and for the lists.
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Outcome {
    /// None: all done.
    pub trouble: Option<Trouble>,
    /// (from, to), with what they look like now
    pub moved: Vec<(String, String)>,
    /// moved, but the original could not be removed: in both places
    pub both: Vec<(String, String)>,
    /// deleted or in the trash
    pub removed: Vec<String>,
    /// ...those of them that are in the trash
    pub trashed: Vec<String>,
    /// not deleted / not moved, still in place
    pub kept: Vec<String>,
    /// can be undone now
    pub undo: bool,
    #[serde(skip)]
    pub stamps: Vec<(Stamp, Stamp)>,
}

pub struct Ops {
    journal: Journal,
    root: Mutex<Option<PathBuf>>,
    plan: Mutex<Option<Plan>>,
    next: std::sync::atomic::AtomicU64,
    /// The last move, turned round.
    last: Mutex<Option<Vec<Item>>>,
    /// The trash refused these: they may be planned to be deleted for good.
    refused: Mutex<Vec<(PathBuf, Stamp)>>,
    busy: AtomicBool,
    cancel: AtomicBool,
    /// The user was told that closing the window now stops this one.
    told: AtomicBool,
    /// Counts the changes made here, see `still`.
    changes: Mutex<u64>,
    album: album::Album,
}

struct Busy<'a>(&'a AtomicBool, #[allow(dead_code)] Option<fsmove::Alone>);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.1 = None; // (first: the next one here may start at once)
        self.0.store(false, Ordering::SeqCst);
    }
}

struct Real<'a> {
    cancel: &'a AtomicBool,
    sizes: Vec<u64>,
    progress: &'a dyn Fn(u64, u64),
}
impl Watch for Real<'_> {
    fn at(&self, step: Step) -> io::Result<()> {
        // Not once originals are being removed, nor while going back.
        let may_stop = !matches!(step, Step::Unlink(_) | Step::Back(_) | Step::Reserved);
        if may_stop && self.cancel.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let before = |k: usize| self.sizes[..k].iter().sum::<u64>() * 2;
        let total = before(self.sizes.len());
        match step {
            Step::Copy(k, n) => (self.progress)(before(k) + n, total),
            Step::Compare(k, n) => (self.progress)(before(k) + self.sizes[k] + n, total),
            _ => {}
        }
        Ok(())
    }
}

impl Ops {
    pub fn new(app_dir: &Path) -> Self {
        Self {
            journal: Journal::open(app_dir.join("unfinished-moves.json")),
            root: Default::default(),
            plan: Default::default(),
            next: Default::default(),
            last: Default::default(),
            refused: Default::default(),
            busy: Default::default(),
            cancel: Default::default(),
            told: Default::default(),
            changes: Default::default(),
            album: Default::default(),
        }
    }

    /// The folder at the top of the folder list.
    pub fn set_root(&self, p: &Path) {
        *self.root.lock().unwrap() = Some(p.to_path_buf());
        // (Leftovers on a drive that was away earlier.)
        if let Ok(_b) = self.start() {
            self.journal.sweep();
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    fn start(&self) -> Result<Busy<'_>, Trouble> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(trouble("busy"));
        }
        let mut b = Busy(&self.busy, None);
        // (Another window of the app, started a second time.)
        b.1 = Some(self.journal.alone().ok_or(trouble("busy"))?);
        self.cancel.store(false, Ordering::SeqCst);
        self.told.store(false, Ordering::SeqCst);
        Ok(b)
    }
    /// The window is being closed: true, once for each operation, if it should stay
    /// open to say that one is running.
    pub fn hold_closing(&self) -> bool {
        self.is_busy() && !self.told.swap(true, Ordering::SeqCst)
    }

    pub fn changes(&self) -> u64 {
        *self.changes.lock().unwrap()
    }
    /// Runs `f` unless something was moved or deleted since `changes()` said `then`
    /// (a folder listed before that would bring the photo back into the list).
    pub fn still<T>(&self, then: u64, f: impl FnOnce() -> T) -> Option<T> {
        let c = self.changes.lock().unwrap();
        (*c == then).then(f)
    }
    pub fn changed<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut c = self.changes.lock().unwrap();
        *c += 1;
        f()
    }

    /// The real place of a folder, if it is in the folder opened.
    fn inside(&self, dir: &Path) -> Result<PathBuf, Trouble> {
        let root = self.root.lock().unwrap().clone().ok_or(trouble("outside"))?;
        let real = |p: &Path| p.canonicalize().map_err(|_| Trouble { names: vec![name_of(p)], ..trouble("away") });
        let (root, dir) = (real(&root)?, real(dir)?);
        if dir.is_dir() && dir.starts_with(&root) {
            Ok(dir)
        } else {
            Err(trouble("outside"))
        }
    }

    /// The photo and what belongs to it, if it is what the list shows (`seen`: size
    /// and time, where known).
    fn unit(&self, path: &Path, seen: (Option<u64>, Option<i64>)) -> Result<Unit, Trouble> {
        let dir = path.parent().filter(|_| path.is_absolute()).ok_or(trouble("outside"))?;
        if path.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
            return Err(trouble("outside"));
        }
        self.inside(dir)?;
        self.gather(path, seen)
    }
    /// (`path` was found to be inside the folder opened.)
    fn gather(&self, path: &Path, seen: (Option<u64>, Option<i64>)) -> Result<Unit, Trouble> {
        let dir = path.parent().unwrap_or(Path::new(""));
        if image_kind(&name_of(path)).is_none() {
            return Err(trouble("kind"));
        }
        let now = fsmove::stamp(path)?;
        if seen.0.is_some_and(|s| s != now.size) || seen.1.is_some_and(|m| m != now.mtime) {
            return Err(Fail::Changed(path.to_path_buf()).into());
        }
        let mut u = live::unit_of(path)?;
        let files = u.files.into_iter().map(|(p, r)| fsmove::stamp(&p).map(|s| (p, r, s))).collect::<Result<Vec<_>, _>>()?;
        // (Never taken along unasked, so one that cannot be read does not stop the photo.)
        let mut raws = Vec::new();
        for n in u.raws {
            let p = dir.join(&n);
            match fsmove::stamp(&p) {
                Ok(s) => raws.push((p, Role::Raw, s)),
                Err(Fail::Gone(_)) => {}
                Err(_) => u.left.push(n),
            }
        }
        Ok(Unit { files, left: u.left, raws })
    }

    fn keep(&self, what: What, Unit { files, left, raws }: Unit, raws_taken: Vec<String>) -> PlanOut {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let out = PlanOut {
            id,
            files: files.iter().map(|(p, r, _)| PlanFile { name: name_of(p), role: *r }).collect(),
            left,
            raws: raws.iter().map(|r| name_of(&r.0)).collect(),
            raws_taken,
            forever: matches!(what, What::Forever(_)),
            refused: if let What::Forever(r) = &what { r.clone() } else { vec![] },
        };
        *self.plan.lock().unwrap() = Some(Plan { id, what, files, raws });
        out
    }

    pub fn plan_move(&self, path: &Path, seen: (Option<u64>, Option<i64>), dest: &Path) -> Result<PlanOut, Trouble> {
        let unit = self.unit(path, seen)?;
        let to = self.inside(dest)?;
        if path.parent().and_then(|p| p.canonicalize().ok()) == Some(to) {
            return Err(trouble("same"));
        }
        let taken_of = |files: &Files| {
            let mut taken = Vec::new();
            for (p, _, _) in files {
                match fsmove::free(&dest.join(name_of(p))) {
                    Err(Fail::Exists(p)) => taken.push(name_of(&p)),
                    r => r?,
                }
            }
            Ok::<_, Trouble>(taken)
        };
        let taken = taken_of(&unit.files)?;
        if !taken.is_empty() {
            return Err(Trouble { names: taken, ..trouble("exists") });
        }
        let raws_taken = taken_of(&unit.raws)?;
        Ok(self.keep(What::Move(dest.to_path_buf()), unit, raws_taken))
    }

    /// `again`: the trash has just refused it (and only then is that remembered).
    pub fn plan_delete(&self, path: &Path, seen: (Option<u64>, Option<i64>), again: bool) -> Result<PlanOut, Trouble> {
        if !again {
            self.refused.lock().unwrap().clear();
        }
        self.plan_delete_with(path, seen, trash::bin_for)
    }
    fn plan_delete_with(&self, path: &Path, seen: (Option<u64>, Option<i64>), bin_for: impl Fn(&Path) -> Bin) -> Result<PlanOut, Trouble> {
        let unit = self.unit(path, seen)?;
        // (A RAW file beside it that was refused says nothing about the photo.)
        let refused: Vec<String> = unit.files.iter().filter(|(p, _, s)| self.was_refused(p, *s)).map(|f| name_of(&f.0)).collect();
        let what = match bin_for(&unit.files[0].0) {
            Bin::No => What::Forever(vec![]),
            _ if !refused.is_empty() => What::Forever(refused),
            _ => What::Trash,
        };
        Ok(self.keep(what, unit, vec![]))
    }
    fn was_refused(&self, p: &Path, s: Stamp) -> bool {
        self.refused.lock().unwrap().iter().any(|r| r.0 == p && r.1 == s)
    }

    /// Does what was planned. A plan works once. `raws`: the RAW files of the same name
    /// too (the user was asked, and said so).
    pub fn run(&self, id: u64, raws: bool, progress: &dyn Fn(u64, u64)) -> Result<Outcome, Trouble> {
        self.run_with(id, raws, None, &trash::put, progress)
    }

    fn run_with(&self, id: u64, raws: bool, watch: Option<&dyn Watch>, bin: &dyn Fn(&Path) -> Result<(), Refused>, progress: &dyn Fn(u64, u64)) -> Result<Outcome, Trouble> {
        let _busy = self.start()?;
        let mut plan = self.plan.lock().unwrap().take().filter(|p| p.id == id).ok_or(trouble("expired"))?;
        if raws {
            plan.files.append(&mut plan.raws);
        }
        for (p, _, _) in &plan.files {
            self.inside(p.parent().unwrap_or(Path::new("")))?;
        }
        let put = |p: &Path| match bin(p) {
            Err(Refused::NoBin) => Err(Trouble { names: vec![name_of(p)], ..trouble("no-bin") }),
            Err(Refused::Failed(e)) => Err(Fail::Io(p.to_path_buf(), e).into()),
            Ok(()) => Ok(()),
        };
        let erase = |p: &Path| std::fs::remove_file(p).map_err(|e| Fail::Io(p.to_path_buf(), e.to_string()).into());
        match plan.what {
            What::Move(dest) => {
                self.inside(&dest)?;
                let items: Vec<Item> = plan.files.iter().map(|(p, _, s)| Item { from: p.clone(), to: dest.join(name_of(p)), stamp: *s }).collect();
                let real = Real { cancel: &self.cancel, sizes: items.iter().map(|i| i.stamp.size).collect(), progress };
                Ok(self.moved(&items, watch.unwrap_or(&real), true))
            }
            What::Trash => {
                let mut out = self.delete(&plan.files, &put);
                out.trashed = out.removed.clone();
                Ok(out)
            }
            What::Forever(refused) if refused.is_empty() => Ok(self.delete(&plan.files, &erase)),
            What::Forever(_) => {
                // First whatever the trash does take, and only then the rest for good.
                let mut out = Outcome::default();
                let mut rest = Vec::new();
                in_order(&mut plan.files);
                let mut stop: Option<Trouble> = plan.files.iter().find_map(|(p, _, s)| fsmove::same(p, *s).err()).map(Into::into);
                for f in plan.files {
                    if stop.is_none() && !self.was_refused(&f.0, f.2) {
                        let mut one = self.delete(std::slice::from_ref(&f), &put);
                        if one.trouble.is_none() {
                            out.removed.append(&mut one.removed);
                            continue;
                        }
                        stop = one.trouble.filter(|t| t.code != "no-bin");
                    }
                    rest.push(f);
                }
                out.trashed = out.removed.clone();
                if stop.is_some() {
                    out.kept = rest.iter().map(|f| f.0.to_string_lossy().into_owned()).collect();
                    out.trouble = stop;
                    return Ok(out);
                }
                let mut gone = self.delete(&rest, &erase);
                out.removed.append(&mut gone.removed);
                Ok(Outcome { trouble: gone.trouble, kept: gone.kept, ..out })
            }
        }
    }

    fn moved(&self, items: &[Item], w: &dyn Watch, remember: bool) -> Outcome {
        self.journal.sweep();
        let r = fsmove::move_all(items, &self.journal, w);
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let pair = |i: &Item| (s(&i.from), s(&i.to));
        let mut out = Outcome::default();
        match r {
            Moved::Done(now) => {
                out.moved = items.iter().map(pair).collect();
                out.stamps = items.iter().zip(&now).map(|(i, n)| (i.stamp, *n)).collect();
                let back = items.iter().zip(&now).map(|(i, n)| Item { from: i.to.clone(), to: i.from.clone(), stamp: *n }).collect();
                *self.last.lock().unwrap() = remember.then_some(back);
                out.undo = remember;
            }
            Moved::AlsoAtSource(now, left, e) => {
                for (k, i) in items.iter().enumerate() {
                    if left.contains(&k) {
                        out.both.push(pair(i));
                    } else {
                        out.moved.push(pair(i));
                        out.stamps.push((i.stamp, now[k]));
                    }
                }
                out.trouble = Some(e.into());
                *self.last.lock().unwrap() = None;
            }
            Moved::Unchanged(e) => {
                out.kept = items.iter().map(|i| s(&i.from)).collect();
                out.trouble = Some(e.into());
            }
            Moved::Split(there, e) => {
                for (k, i) in items.iter().enumerate() {
                    if there.contains(&k) {
                        out.moved.push(pair(i));
                        out.stamps.push((i.stamp, fsmove::stamp(&i.to).unwrap_or(i.stamp)));
                    } else {
                        out.kept.push(s(&i.from));
                    }
                }
                out.trouble = Some(e.into());
                *self.last.lock().unwrap() = None;
            }
        }
        let moved: Vec<_> = out.moved.iter().zip(&out.stamps).map(|((a, b), s)| (PathBuf::from(a), PathBuf::from(b), s.1)).collect();
        self.album_follows(&moved);
        out
    }

    /// Puts the last move back (never over a file that has the old name meanwhile).
    pub fn undo(&self, progress: &dyn Fn(u64, u64)) -> Result<Outcome, Trouble> {
        self.undo_with(None, progress)
    }
    fn undo_with(&self, watch: Option<&dyn Watch>, progress: &dyn Fn(u64, u64)) -> Result<Outcome, Trouble> {
        let _busy = self.start()?;
        let items = self.last.lock().unwrap().clone().ok_or(trouble("nothing"))?;
        // (Another folder may have been opened since. It stays undoable from there.)
        for i in &items {
            for p in [&i.from, &i.to] {
                self.inside(p.parent().unwrap_or(Path::new("")))?;
            }
        }
        let real = Real { cancel: &self.cancel, sizes: items.iter().map(|i| i.stamp.size).collect(), progress };
        let mut out = self.moved(&items, watch.unwrap_or(&real), false);
        // Nothing happened: it can be tried again.
        out.undo = self.last.lock().unwrap().is_some();
        Ok(out)
    }

    /// The photo after its video and edits: if one of these fails, the photo has not been
    /// touched. The RAW file after it: refused by itself, it stays, a photo of its own.
    fn delete(&self, files: &[(PathBuf, Role, Stamp)], gone: &dyn Fn(&Path) -> Result<(), Trouble>) -> Outcome {
        let mut out = Outcome::default();
        let mut order = files.to_vec();
        in_order(&mut order);
        // All must still be what was asked about before the first one goes.
        let mut stop: Option<Trouble> = order.iter().find_map(|(p, _, s)| fsmove::same(p, *s).err()).map(Into::into);
        for (p, _, s) in &order {
            if stop.is_none() {
                stop = fsmove::same(p, *s).map_err(Into::into).and_then(|_| gone(p)).err();
                let is_gone = matches!(fsmove::stamp(p), Err(Fail::Gone(_))) && p.parent().is_some_and(Path::is_dir);
                if is_gone {
                    stop = None; // (also if the call said otherwise)
                    out.removed.push(p.to_string_lossy().into_owned());
                    continue;
                }
                if stop.is_none() {
                    stop = Some(Trouble { names: vec![name_of(p)], detail: "still there".into(), ..trouble("io") });
                }
            }
            out.kept.push(p.to_string_lossy().into_owned());
        }
        if let Some(t) = stop {
            if t.code == "no-bin" {
                self.refused.lock().unwrap().extend(files.iter().filter(|f| t.names.contains(&name_of(&f.0))).map(|f| (f.0.clone(), f.2)));
            }
            out.trouble = Some(t);
        }
        out
    }
}

fn in_order(files: &mut Files) {
    files.sort_by_key(|f| match f.1 {
        Role::Video => 0,
        Role::Edits => 1,
        Role::Photo => 2,
        Role::Raw => 3,
    });
}

/// A listing after files left it and came into it.
pub fn edit_listing(l: &mut Listing, gone: &[String], new: &[(String, Stamp)]) {
    l.files.retain(|f| !gone.contains(&f.name) && !new.iter().any(|n| n.0 == f.name));
    l.files.extend(
        new.iter().filter(|n| image_kind(&n.0).is_some()).map(|(n, s)| FileEntry { name: n.clone(), size: Some(s.size), mtime: Some(s.mtime) }),
    );
    l.files.sort_by(|a, b| crate::listing::natural_cmp(&a.name, &b.name));
}

#[cfg(test)]
mod album_tests;
#[cfg(test)]
mod tests;
