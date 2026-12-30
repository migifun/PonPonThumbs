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
}
struct PlanItem {
    id: u64,
    files: Files,
    /// RAW files of the same name that are not in the album themselves
    raws: Files,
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

/// "IMG_1.JPG", 2 → "IMG_1 (2).JPG"
fn numbered(name: &str, n: usize) -> String {
    match (n, name.rsplit_once('.')) {
        (0 | 1, _) => name.to_string(),
        (_, Some((s, e))) if !s.is_empty() => format!("{s} ({n}).{e}"),
        _ => format!("{name} ({n})"),
    }
}

/// What is at the destination under a name.
#[derive(PartialEq, Clone, Copy)]
enum There {
    Nothing,
    /// a file of this size and date: probably this one
    Alike,
    Other,
}
fn there(p: &Path, s: Stamp) -> There {
    match fsmove::stamp(p) {
        Err(Fail::Gone(_)) => There::Nothing,
        Ok(t) if t.size == s.size && fsmove::same_time(t, s) => There::Alike,
        _ => There::Other,
    }
}

/// Numbers for all: photos of one shot (same folder, same name) get one number, no two
/// shots the same name, and nothing that is there is in the way.
fn number_all(items: &mut [PlanItem], dest: &Path, names: &HashSet<String>) {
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
    for shot in shots {
        let files: Vec<(String, Stamp)> = shot.iter().flat_map(|&k| items[k].files.iter().chain(&items[k].raws)).map(|f| (name_of(&f.0), f.2)).collect();
        let n = (1..)
            .find(|&n| {
                files.iter().all(|(f, s)| {
                    let to = numbered(f, n);
                    !used.contains(&live::stem(&to)) && (!names.contains(&live::plain(&to)) || there(&dest.join(&to), *s) != There::Other)
                })
            })
            .unwrap_or(1);
        used.extend(files.iter().map(|f| live::stem(&numbered(&f.0, n))));
        for k in shot {
            items[k].number = n;
        }
    }
}

struct Real<'a> {
    cancel: &'a AtomicBool,
    sizes: Vec<u64>,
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
        let own = |k: usize| self.sizes[..k].iter().sum::<u64>() * 2;
        let tell = |n: u64| (self.progress)((self.before + n).min(self.total), self.total, self.at.0, self.at.1);
        match step {
            Step::Copy(k, n) => tell(own(k) + n),
            Step::Compare(k, n) => tell(own(k) + self.sizes[k] + n),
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
                items.push(PlanItem { id: *id, files, raws: u.raws.clone(), number: 1 });
            }
        }
        drop(known);
        for i in &mut items {
            i.raws.retain(|r| seen.insert(r.0.clone()));
        }
        let io = |e: io::Error| Trouble::from(Fail::Io(dest.to_path_buf(), e.to_string()));
        let mut names = HashSet::new();
        for e in std::fs::read_dir(dest).map_err(io)? {
            names.insert(live::plain(&e.map_err(io)?.file_name().to_string_lossy()));
        }
        number_all(&mut items, dest, &names);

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
                !names.contains(&live::plain(&to)) || there(&dest.join(to), f.2) == There::Nothing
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
        *self.album.plan.lock().unwrap() = Some(CopyPlan { id: out.id, dest: dest.to_path_buf(), items });
        Ok(out)
    }

    /// Copies what was planned. One that fails does not keep the others from being
    /// copied, unless the destination itself is the trouble (full, unplugged).
    pub fn run_copy(&self, id: u64, raws: bool, progress: CopyProgress) -> Result<CopyOutcome, Trouble> {
        self.run_copy_with(id, raws, None, progress)
    }

    pub(super) fn run_copy_with(&self, id: u64, raws: bool, watch: Option<&dyn Watch>, progress: CopyProgress) -> Result<CopyOutcome, Trouble> {
        let _busy = self.start()?;
        let CopyPlan { dest, mut items, .. } = self.album.plan.lock().unwrap().take().filter(|p| p.id == id).ok_or(trouble("expired"))?;
        self.journal.sweep();
        if raws {
            for i in &mut items {
                i.files.append(&mut i.raws);
            }
        }
        let size = |f: &Files| f.iter().map(|f| f.2.size).sum::<u64>() * 2;
        let total = items.iter().map(|i| size(&i.files)).sum();
        let of = items.len();
        // Names other photos of this copy have or will have.
        let mut used: HashMap<String, usize> = HashMap::new();
        for (k, i) in items.iter().enumerate() {
            used.extend(i.files.iter().map(|f| (live::stem(&numbered(&name_of(&f.0), i.number)), k)));
        }
        let mut out = CopyOutcome { trouble: None, items: vec![], files: 0 };
        let mut before = 0;
        // Folders that could not be reached: not asked again for each photo (each time
        // that may take long).
        let mut away: HashSet<PathBuf> = HashSet::new();
        for (k, i) in items.iter().enumerate() {
            let real = Real { cancel: &self.cancel, sizes: i.files.iter().map(|f| f.2.size).collect(), before, total, at: (k + 1, of), progress };
            let w = watch.unwrap_or(&real);
            before += size(&i.files);
            let dir = i.files[0].0.parent().unwrap_or(Path::new("")).to_path_buf();
            let as_is = || i.files.iter().map(|f| (name_of(&f.0), name_of(&f.0))).collect::<Vec<_>>();
            let mut one = CopiedItem { id: i.id, state: State::Left, names: as_is(), trouble: None };
            if out.trouble.is_none() && self.cancel.load(Ordering::SeqCst) {
                out.trouble = Some(trouble("cancelled"));
            }
            if out.trouble.is_none() {
                let r = if away.contains(&dir) { Err((vec![], Fail::Gone(i.files[0].0.clone()))) } else { self.copy_one(i, &dest, &used, k, w) };
                match r {
                    Ok((names, copied)) => {
                        one.state = if copied > 0 { State::Copied } else { State::Already };
                        out.files += copied;
                        one.names = names;
                    }
                    Err((_, Fail::Cancelled)) => out.trouble = Some(trouble("cancelled")),
                    // Not this photo's fault: the next ones would fail as well.
                    Err((_, e)) if matches!(e, Fail::Full(_)) || at_dest(&e) || !dest.is_dir() => {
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
                        if !there.is_empty() {
                            one.names = there;
                        }
                        one.trouble = Some(t);
                    }
                }
            }
            out.items.push(one);
        }
        Ok(out)
    }

    /// One photo with all that belongs to it: all files, or none. (Names there, files copied.)
    #[allow(clippy::type_complexity)]
    fn copy_one(&self, i: &PlanItem, dest: &Path, used: &HashMap<String, usize>, k: usize, w: &dyn Watch) -> Result<(Vec<(String, String)>, usize), (Vec<(String, String)>, Fail)> {
        let mut files = i.files.clone();
        let mut n = i.number;
        let mut again = true;
        'name: loop {
            let to = |f: &(PathBuf, Role, Stamp), n: usize| dest.join(numbered(&name_of(&f.0), n));
            let names = |files: &Files| files.iter().map(|f| (name_of(&f.0), numbered(&name_of(&f.0), n))).collect::<Vec<_>>();
            if n > i.number && files.iter().any(|f| used.get(&live::stem(&numbered(&name_of(&f.0), n))).is_some_and(|&o| o != k)) {
                n += 1;
                continue;
            }
            let mut todo = Vec::new();
            for (at, f) in files.iter().enumerate() {
                match there(&to(f, n), f.2) {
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
                        Err(e) => return Err((vec![], e)),
                    },
                }
            }
            if todo.is_empty() {
                return Ok((names(&files), 0));
            }
            match fsmove::copy_new(&todo, &self.journal, w) {
                Ok(_) => return Ok((names(&files), todo.len())),
                // (Whole and compared, only that its original has gone since.)
                Err(Moved::Split(there, _)) if there.len() == todo.len() => return Ok((names(&files), todo.len())),
                Err(Moved::Split(there, e)) => return Err((there.iter().map(|&k| (name_of(&todo[k].from), name_of(&todo[k].to))).collect(), e)),
                // Someone took the name just now.
                Err(Moved::Unchanged(Fail::Exists(_))) => n += 1,
                // Edited since it was picked, or a part of it gone: as it is now.
                Err(Moved::Unchanged(Fail::Changed(_) | Fail::Gone(_))) if again => {
                    again = false;
                    let raws: Files = files.iter().filter(|f| f.1 == Role::Raw).cloned().collect();
                    let now = self.gather(&files[0].0, (None, None)).map_err(|_| (vec![], fsmove::stamp(&files[0].0).err().unwrap_or(Fail::Changed(files[0].0.clone()))))?;
                    files = now.files;
                    for (p, r, _) in raws {
                        if !files.iter().any(|f| f.0 == p) {
                            files.push((p.clone(), r, fsmove::stamp(&p).map_err(|e| (vec![], e))?));
                        }
                    }
                }
                Err(Moved::Unchanged(e)) => return Err((vec![], e)),
                Err(m) => return Err((vec![], Fail::Io(files[0].0.clone(), format!("{m:?}")))),
            }
        }
    }
}

/// Our temporary file is what failed: the destination is the trouble, not the photo.
fn at_dest(e: &Fail) -> bool {
    matches!(e, Fail::Io(p, _) if fsmove::is_temp(p))
}
