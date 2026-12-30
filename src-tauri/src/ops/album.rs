//! The album: photos picked in any folders, copied together to a folder the user chose.
//! The originals are only ever read.
//!
//! `look` takes a photo in: what belongs to it (as for moving: `live`), and how large it
//! all is. The UI keeps which ones are in the album; it names them by number, so only
//! photos that were inside the folder opened when they were picked can be copied.
//! `plan_copy` says what would be done, `run_copy` does it, once.
//!
//! Nothing at the destination is replaced. A name taken there, or used twice (the same
//! name from two folders), gets a number: the same one for all files of a photo, and for
//! the JPEG and the RAW file of one shot. A photo that is there already, to the last
//! byte, is not copied again.

use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Serialize, Debug, PartialEq)]
pub struct AlbumFile {
    pub path: String,
    pub name: String,
    pub role: Role,
    pub size: u64,
}
#[derive(Serialize, Debug)]
pub struct Looked {
    pub id: u64,
    pub files: Vec<AlbumFile>,
    /// same name, not surely part of it: not copied along
    pub left: Vec<String>,
}

#[derive(Default)]
pub(super) struct Album {
    known: Mutex<HashMap<u64, Unit>>,
    plan: Mutex<Option<CopyPlan>>,
}

struct CopyPlan {
    id: u64,
    dest: PathBuf,
    items: Vec<PlanItem>,
    names: Names,
}
struct PlanItem {
    id: u64,
    files: Files,
    /// RAW files of the same name that are not in the album themselves
    raws: Files,
    /// other names beside it when it was picked
    left: Vec<String>,
    /// 1: as it is called; 2, 3...: with this number
    number: usize,
}

#[derive(Serialize, Debug)]
pub struct CopyPlanOut {
    pub id: u64,
    /// photos and files to be copied, and their size
    pub photos: usize,
    pub files: usize,
    pub bytes: u64,
    /// names that change: (from, to)
    pub renamed: Vec<(String, String)>,
    /// seem to be there already (compared before that is believed)
    pub already: usize,
    /// RAW files beside them: copied only if the user says so
    pub raws: Vec<String>,
    pub raw_bytes: u64,
    /// space left there, if known
    pub free: Option<u64>,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Copied,
    /// was there already, the same to the last byte
    Already,
    Failed,
    /// not tried (stopped before)
    Left,
}
#[derive(Serialize, Debug, PartialEq)]
pub struct CopiedItem {
    pub id: u64,
    pub state: State,
    /// (name, its name there)
    pub names: Vec<(String, String)>,
    pub trouble: Option<Trouble>,
    /// names there that stay although it failed: their original went away meanwhile
    pub stays: Vec<String>,
    /// what is not as it was when it was picked
    pub notes: Vec<Note>,
}
#[derive(Serialize, Debug, PartialEq)]
pub struct Note {
    /// changed: the file is not the one picked any more, copied as it is now;
    /// added: belongs to it and has come since, copied too; raw: a RAW file beside it
    /// that has come since, not copied; raw-gone: one that was to be copied too
    pub code: &'static str,
    pub names: Vec<String>,
}
#[derive(Serialize, Debug, PartialEq)]
pub struct CopyOutcome {
    /// why it stopped before the end
    pub trouble: Option<Trouble>,
    pub items: Vec<CopiedItem>,
    /// files copied
    pub files: usize,
}

/// Told now and then: bytes done of all (copying and comparing), photo number, of how many.
pub type CopyProgress<'a> = &'a dyn Fn(u64, u64, usize, usize);

/// Longest name everywhere (bytes on a Mac, UTF-16 units elsewhere).
const LONGEST: usize = 255;
/// Room for the ending, so that a JPEG and the RAW file beside it are cut alike.
const ENDING: usize = 5;

/// "IMG_1.JPG", 2 → "IMG_1 (2).JPG". Too long with the number: the name before it is cut.
fn numbered(name: &str, n: usize) -> String {
    if n <= 1 {
        return name.to_string();
    }
    let (stem, end) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let number = format!(" ({n})");
    // (Longer in bytes already: its drive counts letters.)
    let len = |c: char| if name.len() <= LONGEST { c.len_utf8() } else { c.len_utf16() };
    let mut room = LONGEST - number.len() - end.chars().map(len).sum::<usize>().max(ENDING).min(LONGEST / 2);
    let cut: String = stem.chars().take_while(|&c| room.checked_sub(len(c)).map(|r| room = r).is_some()).collect();
    format!("{}{number}{end}", if cut.len() < stem.len() { cut.trim_end() } else { stem })
}

/// What is at the destination under a name.
#[derive(PartialEq, Clone, Copy)]
enum There {
    Nothing,
    /// a file of this size and date: probably this one
    Alike,
    Other,
}
/// An error is not an answer: the next name would only give the same one.
fn there(p: &Path, s: Stamp) -> Result<There, Fail> {
    match fsmove::stamp(p) {
        Err(Fail::Gone(_)) => Ok(There::Nothing),
        Ok(t) if t.size == s.size && fsmove::same_time(t, s) => Ok(There::Alike),
        Ok(_) | Err(Fail::Changed(_)) => Ok(There::Other),
        Err(e) => Err(e),
    }
}

/// The names at the destination, by what they are called without the ending.
type Names = HashMap<String, Vec<String>>;
fn listed(names: &Names, name: &str) -> bool {
    names.get(&live::stem(name)).is_some_and(|l| l.iter().any(|x| live::plain(x) == live::plain(name)))
}

/// Would the files of one shot, with this number, meet something else there? Also when
/// only the ending differs ("IMG_1.CR3" of another shot beside our "IMG_1.JPG" would look
/// like its RAW file). What was copied from beside it earlier is not something else.
fn taken(files: &[&(PathBuf, Role, Stamp)], left: &[PathBuf], n: usize, dest: &Path, names: &Names) -> Result<bool, Fail> {
    let to = |p: &Path| numbered(&name_of(p), n);
    let mut mates: Vec<&String> = Vec::new();
    for f in files {
        for m in names.get(&live::stem(&to(&f.0))).into_iter().flatten() {
            if !mates.contains(&m) && (image_kind(m).is_some() || m.to_lowercase().ends_with(".aae")) {
                mates.push(m);
            }
        }
    }
    for m in mates {
        let same = |p: &Path| live::plain(&to(p)) == live::plain(m);
        let was = match files.iter().find(|f| same(&f.0)) {
            Some(f) => f.2,
            None => match left.iter().find(|p| same(p)).map(|p| fsmove::stamp(p)) {
                Some(Ok(s)) => s,
                _ => return Ok(true),
            },
        };
        if there(&dest.join(m), was)? == There::Other {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Numbers for all: photos of one shot (same folder, same name) get one number, no two
/// shots the same name, and nothing that is there is in the way.
fn number_all(items: &mut [PlanItem], dest: &Path, names: &Names) -> Result<(), Fail> {
    let mut shots: Vec<Vec<usize>> = Vec::new();
    let mut by: HashMap<(PathBuf, String), usize> = HashMap::new();
    for (k, i) in items.iter().enumerate() {
        let p = &i.files[0].0;
        let key = (p.parent().unwrap_or(Path::new("")).to_path_buf(), live::stem(&name_of(p)));
        let at = *by.entry(key).or_insert(shots.len());
        if at == shots.len() {
            shots.push(vec![]);
        }
        shots[at].push(k);
    }
    let mut used: HashSet<String> = HashSet::new();
    // (Each number passed is passed because of a name there or one used here. So one of
    // these is free.)
    let most = 2 + names.len() + items.iter().map(|i| i.files.len() + i.raws.len()).sum::<usize>();
    for shot in shots {
        let files: Vec<_> = shot.iter().flat_map(|&k| items[k].files.iter().chain(&items[k].raws)).collect();
        let left: Vec<PathBuf> = shot.iter().flat_map(|&k| items[k].left()).collect();
        let mut n = 1;
        while n < most && (files.iter().any(|f| used.contains(&live::stem(&numbered(&name_of(&f.0), n)))) || taken(&files, &left, n, dest, names)?) {
            n += 1;
        }
        used.extend(files.iter().map(|f| live::stem(&numbered(&name_of(&f.0), n))));
        for k in shot {
            items[k].number = n;
        }
    }
    Ok(())
}
impl PlanItem {
    fn left(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let dir = self.files[0].0.parent().unwrap_or(Path::new(""));
        self.left.iter().map(move |n| dir.join(n))
    }
}

struct Real<'a> {
    cancel: &'a AtomicBool,
    /// of the files being copied now (they may be others than planned, see `now`)
    sizes: std::cell::RefCell<Vec<u64>>,
    /// it only goes up, from one photo to the next as well
    told: &'a std::cell::Cell<u64>,
    /// bytes done before this photo, of all
    before: u64,
    total: u64,
    at: (usize, usize),
    progress: CopyProgress<'a>,
}
impl Watch for Real<'_> {
    fn at(&self, step: Step) -> io::Result<()> {
        if self.cancel.load(Ordering::SeqCst) && step != Step::Reserved {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // (`k` may lie outside: another list of files than thought is no reason to stop.)
        let sizes = self.sizes.borrow();
        let own = |k: usize| sizes.iter().take(k).sum::<u64>() * 2;
        let tell = |n: u64| {
            self.told.set((self.before + n).min(self.total).max(self.told.get()));
            (self.progress)(self.told.get(), self.total, self.at.0, self.at.1)
        };
        match step {
            Step::Copy(k, n) => tell(own(k) + n),
            Step::Compare(k, n) => tell(own(k) + sizes.get(k).copied().unwrap_or(0) + n),
            _ => {}
        }
        Ok(())
    }
}

impl Ops {
    /// Takes a photo of the folder opened in: nothing is changed, only looked at.
    pub fn look(&self, path: &Path) -> Result<Looked, Trouble> {
        let unit = self.unit(path, (None, None))?;
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let out = Looked {
            id,
            files: unit.files.iter().map(|(p, r, s)| AlbumFile { path: p.to_string_lossy().into_owned(), name: name_of(p), role: *r, size: s.size }).collect(),
            left: unit.left.clone(),
        };
        self.album.known.lock().unwrap().insert(id, unit);
        Ok(out)
    }

    /// Photos moved here are still in the album.
    pub(super) fn album_follows(&self, moved: &[(PathBuf, PathBuf, Stamp)]) {
        for u in self.album.known.lock().unwrap().values_mut() {
            for f in u.files.iter_mut().chain(&mut u.raws) {
                if let Some((_, to, s)) = moved.iter().find(|m| m.0 == f.0) {
                    (f.0, f.2) = (to.clone(), *s);
                }
            }
        }
    }

    /// What copying these (numbers from `look`) to `dest` would do. The originals are not
    /// even looked at here (they may be many, on a slow drive).
    pub fn plan_copy(&self, ids: &[u64], dest: &Path) -> Result<CopyPlanOut, Trouble> {
        if !dest.is_absolute() || !dest.is_dir() {
            return Err(Trouble { names: vec![name_of(dest)], ..trouble("away") });
        }
        let known = self.album.known.lock().unwrap();
        // Each file once.
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut items = Vec::new();
        for id in ids {
            let u = known.get(id).ok_or(trouble("expired"))?;
            let files: Files = u.files.iter().filter(|f| seen.insert(f.0.clone())).cloned().collect();
            if !files.is_empty() {
                items.push(PlanItem { id: *id, files, raws: u.raws.clone(), left: u.left.clone(), number: 1 });
            }
        }
        drop(known);
        for i in &mut items {
            i.raws.retain(|r| seen.insert(r.0.clone()));
        }
        let io = |e: io::Error| Trouble::from(Fail::Io(dest.to_path_buf(), e.to_string()));
        let mut names = Names::new();
        for e in std::fs::read_dir(dest).map_err(io)? {
            let n = e.map_err(io)?.file_name().to_string_lossy().into_owned();
            names.entry(live::stem(&n)).or_default().push(n);
        }
        // (An error of the destination: said now, about the folder.)
        let say = |e: Fail| Trouble { names: vec![name_of(dest)], ..e.into() };
        number_all(&mut items, dest, &names).map_err(say)?;

        let mut out = CopyPlanOut {
            id: self.next.fetch_add(1, Ordering::SeqCst) + 1,
            photos: 0,
            files: 0,
            bytes: 0,
            renamed: vec![],
            already: 0,
            raws: vec![],
            raw_bytes: 0,
            free: fsmove::free_space(dest),
        };
        for i in &items {
            let new = |f: &&(PathBuf, Role, Stamp)| {
                let to = numbered(&name_of(&f.0), i.number);
                !listed(&names, &to) || there(&dest.join(to), f.2).is_ok_and(|t| t == There::Nothing)
            };
            let todo: Vec<_> = i.files.iter().filter(new).collect();
            if todo.is_empty() {
                out.already += 1;
            } else {
                out.photos += 1;
                out.files += todo.len();
                out.bytes += todo.iter().map(|f| f.2.size).sum::<u64>();
                if i.number > 1 {
                    out.renamed.extend(todo.iter().map(|f| (name_of(&f.0), numbered(&name_of(&f.0), i.number))));
                }
            }
            for r in i.raws.iter().filter(new) {
                out.raws.push(name_of(&r.0));
                out.raw_bytes += r.2.size;
            }
        }
        *self.album.plan.lock().unwrap() = Some(CopyPlan { id: out.id, dest: dest.to_path_buf(), items, names });
        Ok(out)
    }

    /// Copies what was planned. One that fails does not keep the others from being
    /// copied, unless the destination itself is the trouble (full, unplugged).
    pub fn run_copy(&self, id: u64, raws: bool, progress: CopyProgress) -> Result<CopyOutcome, Trouble> {
        self.run_copy_with(id, raws, None, progress)
    }

    pub(super) fn run_copy_with(&self, id: u64, raws: bool, watch: Option<&dyn Watch>, progress: CopyProgress) -> Result<CopyOutcome, Trouble> {
        let _busy = self.start()?;
        let CopyPlan { dest, items, names: listed, .. } = self.album.plan.lock().unwrap().take().filter(|p| p.id == id).ok_or(trouble("expired"))?;
        self.journal.sweep();
        let size = |i: &PlanItem| i.files.iter().chain(i.raws.iter().filter(|_| raws)).map(|f| f.2.size).sum::<u64>() * 2;
        let total = items.iter().map(size).sum();
        let of = items.len();
        // Names other photos of this copy have or will have.
        let mut used: HashMap<String, usize> = HashMap::new();
        for (k, i) in items.iter().enumerate() {
            used.extend(i.files.iter().chain(&i.raws).map(|f| (live::stem(&numbered(&name_of(&f.0), i.number)), k)));
        }
        let mut job = CopyJob { dest: &dest, listed: &listed, used, own: items.iter().flat_map(|i| i.files.iter().map(|f| f.0.clone())).collect(), beside: HashMap::new(), raws };
        let mut out = CopyOutcome { trouble: None, items: vec![], files: 0 };
        let mut before = 0;
        let told = std::cell::Cell::new(0);
        // Folders that could not be reached: not asked again for each photo (each time
        // that may take long).
        let mut away: HashSet<PathBuf> = HashSet::new();
        for (k, i) in items.iter().enumerate() {
            let real = Real { cancel: &self.cancel, sizes: Default::default(), told: &told, before, total, at: (k + 1, of), progress };
            let w = watch.unwrap_or(&real);
            before += size(i);
            let dir = i.files[0].0.parent().unwrap_or(Path::new("")).to_path_buf();
            let as_is = || i.files.iter().map(|f| (name_of(&f.0), name_of(&f.0))).collect::<Vec<_>>();
            let mut one = CopiedItem { id: i.id, state: State::Left, names: as_is(), trouble: None, stays: vec![], notes: vec![] };
            if out.trouble.is_none() && self.cancel.load(Ordering::SeqCst) {
                out.trouble = Some(trouble("cancelled"));
            }
            if out.trouble.is_none() {
                let r = if away.contains(&dir) { Err((vec![], Fail::Gone(i.files[0].0.clone()))) } else { self.copy_one(i, k, &mut job, w, &|s| *real.sizes.borrow_mut() = s, &mut one.notes) };
                match r {
                    Ok((names, copied)) => {
                        one.state = if copied > 0 { State::Copied } else { State::Already };
                        out.files += copied;
                        one.names = names;
                    }
                    Err((_, Fail::Cancelled)) => out.trouble = Some(trouble("cancelled")),
                    // Not this photo's fault: the next ones would fail as well.
                    // (Or was it only this one? Then the place itself still takes a file.)
                    Err((_, e)) if matches!(e, Fail::Full(_)) || !dest.is_dir() || ((at_dest(&e, &dest) || matches!(e, Fail::Date(_))) && !fsmove::can_write(&dest, &self.journal)) => {
                        one.state = State::Failed;
                        // (The temporary file means nothing to the user.)
                        let t = if dest.is_dir() { Trouble::from(e) } else { trouble("dest-away") };
                        let t = Trouble { names: vec![name_of(&dest)], ..t };
                        one.trouble = Some(Trouble::clone(&t));
                        out.trouble = Some(t);
                    }
                    Err((there, e)) => {
                        one.state = State::Failed;
                        let mut t: Trouble = if away.contains(&dir) { trouble("away") } else { e.into() };
                        if t.code == "away" {
                            t.names = vec![name_of(&dir)];
                            away.insert(dir);
                        }
                        one.stays = there;
                        one.trouble = Some(t);
                    }
                }
            }
            out.items.push(one);
        }
        Ok(out)
    }

    /// One photo with all that belongs to it: all files, or none. (Names there, files
    /// copied. Failed: the names that stay there all the same.) `sizes` is told what is
    /// copied.
    #[allow(clippy::type_complexity)]
    fn copy_one(&self, i: &PlanItem, k: usize, job: &mut CopyJob, w: &dyn Watch, sizes: &dyn Fn(Vec<u64>), notes: &mut Vec<Note>) -> Result<(Vec<(String, String)>, usize), (Vec<String>, Fail)> {
        let mut files = job.now(self, i, false, notes).map_err(|e| (vec![], e))?;
        let left: Vec<PathBuf> = i.left().chain(i.raws.iter().map(|r| r.0.clone())).collect();
        let mut n = i.number;
        let mut again = true;
        // Names found taken one after another. (Each may take a moment to ask for.)
        let mut tried = 0;
        'name: loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err((vec![], Fail::Cancelled));
            }
            let to = |f: &(PathBuf, Role, Stamp), n: usize| job.dest.join(numbered(&name_of(&f.0), n));
            let names = |files: &Files| files.iter().map(|f| (name_of(&f.0), numbered(&name_of(&f.0), n))).collect::<Vec<_>>();
            if n > i.number {
                if files.iter().any(|f| job.used.get(&live::stem(&numbered(&name_of(&f.0), n))).is_some_and(|&o| o != k)) {
                    n += 1; // (as many as there are photos, at most)
                    continue;
                }
                tried += 1;
                if tried > 10_000 {
                    return Err((vec![], Fail::Exists(to(&files[0], n))));
                }
                if taken(&files.iter().collect::<Vec<_>>(), &left, n, job.dest, job.listed).map_err(|e| (vec![], e))? {
                    n += 1;
                    continue;
                }
            }
            sizes(files.iter().map(|f| f.2.size).collect());
            let mut todo = Vec::new();
            for (at, f) in files.iter().enumerate() {
                match there(&to(f, n), f.2).map_err(|e| (vec![], e))? {
                    There::Nothing => todo.push(Item { from: f.0.clone(), to: to(f, n), stamp: f.2 }),
                    There::Other => {
                        n += 1;
                        continue 'name;
                    }
                    There::Alike => match fsmove::equal(at, &f.0, &to(f, n), w) {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            n += 1;
                            continue 'name;
                        }
                        // (What is there cannot be read: not known to be this one.)
                        Err(Fail::Io(p, _)) if p == to(f, n) && job.dest.is_dir() => {
                            n += 1;
                            continue 'name;
                        }
                        // (A part of it that went: what is left of it, as below.)
                        Err(Fail::Gone(_)) if again => {
                            again = false;
                            files = job.now(self, i, true, notes).map_err(|e| (vec![], e))?;
                            n = i.number;
                            continue 'name;
                        }
                        Err(e) => return Err((vec![], e)),
                    },
                }
            }
            if todo.is_empty() {
                return Ok((names(&files), 0));
            }
            sizes(todo.iter().map(|t| t.stamp.size).collect());
            match fsmove::copy_new(&todo, &self.journal, w) {
                Ok(_) => return Ok((names(&files), todo.len())),
                // (Whole and compared, only that its original has gone since.)
                Err(Moved::Split(there, _)) if there.len() == todo.len() => return Ok((names(&files), todo.len())),
                Err(Moved::Split(there, e)) => return Err((there.iter().map(|&k| name_of(&todo[k].to)).collect(), e)),
                // Someone took the name just now.
                Err(Moved::Unchanged(Fail::Exists(_))) => n += 1,
                // Edited since it was picked, or a part of it gone: as it is now.
                Err(Moved::Unchanged(Fail::Changed(_) | Fail::Gone(_))) if again => {
                    again = false;
                    files = job.now(self, i, true, notes).map_err(|e| (vec![], e))?;
                    n = i.number;
                }
                Err(Moved::Unchanged(e)) => return Err((vec![], e)),
                Err(m) => return Err((vec![], Fail::Io(files[0].0.clone(), format!("{m:?}")))),
            }
        }
    }
}

/// What the photos of one copy share.
struct CopyJob<'a> {
    dest: &'a Path,
    /// what was there when it was planned
    listed: &'a Names,
    /// names there that photos of this copy have or will have, and which photo
    used: HashMap<String, usize>,
    /// files that are in the album by themselves
    own: HashSet<PathBuf>,
    /// the names in the folders the photos are in, by what they are called without the
    /// ending: each folder is listed once for all its photos
    beside: HashMap<PathBuf, Names>,
    /// with the RAW files of the same name
    raws: bool,
}
impl CopyJob<'_> {
    /// The files of a photo as they are now: it may have been edited, or got more files,
    /// since it was picked. `anew`: something was found to be different.
    fn now(&mut self, ops: &Ops, i: &PlanItem, anew: bool, notes: &mut Vec<Note>) -> Result<Files, Fail> {
        let main = &i.files[0].0;
        let dir = main.parent().unwrap_or(Path::new("")).to_path_buf();
        let planned: Files = i.files.iter().chain(i.raws.iter().filter(|_| self.raws)).cloned().collect();
        let known: Vec<String> = i.files.iter().chain(&i.raws).map(|f| name_of(&f.0)).chain(i.left.iter().cloned()).collect();
        let beside = self.beside.entry(dir.clone()).or_insert_with(|| {
            let mut l = Names::new();
            // (Not to be listed: copying the photos says why.)
            for n in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()) {
                if !n.starts_with('.') {
                    l.entry(live::stem(&n)).or_default().push(n);
                }
            }
            l
        });
        let is_new = |n: &String| !known.iter().any(|x| live::plain(x) == live::plain(n));
        if !anew && !beside.get(&live::stem(&name_of(main))).is_some_and(|l| l.iter().any(is_new)) {
            return Ok(planned);
        }
        let now = match ops.gather(main, (None, None)) {
            Ok(u) => u,
            // (Not told by looking again: copying what was planned says what is wrong.)
            Err(_) if !anew => return Ok(planned),
            Err(_) => return Err(fsmove::stamp(main).err().unwrap_or(Fail::Changed(main.clone()))),
        };
        // (Looked at a second time: what is said is as it is now.)
        notes.clear();
        let mut note = |code: &'static str, names: Vec<String>| {
            if !names.is_empty() {
                notes.push(Note { code, names });
            }
        };
        let own = |f: &&(PathBuf, Role, Stamp)| !self.own.contains(&f.0) || i.files.iter().any(|x| x.0 == f.0);
        let mut files: Files = now.files.iter().filter(own).cloned().collect();
        let raws: Files = now.raws.iter().filter(own).cloned().collect();
        let was = |f: &(PathBuf, Role, Stamp)| planned.iter().find(|x| x.0 == f.0);
        let new_raws: Vec<String> = raws.iter().map(|f| name_of(&f.0)).filter(is_new).collect();
        if self.raws {
            files.extend(raws);
            note("raw-gone", i.raws.iter().filter(|r| matches!(fsmove::stamp(&r.0), Err(Fail::Gone(_)))).map(|r| name_of(&r.0)).collect());
        } else {
            note("raw", new_raws);
        }
        // Ticked with it, but not copied: deleted, or something else by now.
        let (apart, gone): (Vec<_>, Vec<_>) = i.files.iter().filter(|x| !files.iter().any(|f| f.0 == x.0)).partition(|x| !matches!(fsmove::stamp(&x.0), Err(Fail::Gone(_))));
        note("gone", gone.iter().map(|x| name_of(&x.0)).collect());
        note("apart", apart.iter().map(|x| name_of(&x.0)).collect());
        note("changed", files.iter().filter(|f| was(f).is_some_and(|x| x.2 != f.2)).map(|f| name_of(&f.0)).collect());
        note("added", files.iter().filter(|f| was(f).is_none()).map(|f| name_of(&f.0)).collect());
        Ok(files)
    }
}

/// Writing there is what failed (not reading the photo).
fn at_dest(e: &Fail, dest: &Path) -> bool {
    matches!(e, Fail::Io(p, _) if fsmove::is_temp(p) || p.parent() == Some(dest))
}
