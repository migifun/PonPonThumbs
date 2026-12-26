//! Only with files made here, in the system's temporary folder (or in the folder
//! named by PPT_OTHER_DRIVES, to run against real other drives).

use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Runs `f` at every step; can pretend there is another drive / no exclusive rename.
struct W<'a> {
    f: Box<dyn Fn(Step) -> io::Result<()> + 'a>,
    other: bool,
    plain: bool,
    steps: RefCell<Vec<Step>>,
}
impl Watch for W<'_> {
    fn at(&self, s: Step) -> io::Result<()> {
        self.steps.borrow_mut().push(s);
        (self.f)(s)
    }
    fn other_drive(&self) -> bool {
        self.other
    }
    fn no_exclusive(&self) -> bool {
        self.plain
    }
}
fn watch<'a>(other: bool, plain: bool, f: impl Fn(Step) -> io::Result<()> + 'a) -> W<'a> {
    W { f: Box::new(f), other, plain, steps: Default::default() }
}
/// same drive / same drive without exclusive rename / another drive / another without
const WAYS: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

struct Dirs {
    root: PathBuf,
    a: PathBuf,
    b: PathBuf,
    j: Journal,
}
impl Drop for Dirs {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).ok();
        std::fs::remove_dir_all(&self.b).ok();
    }
}
fn dirs(name: &str) -> Dirs {
    dirs_on(name, None)
}
fn dirs_on(name: &str, other: Option<PathBuf>) -> Dirs {
    static N: AtomicU64 = AtomicU64::new(0);
    let id = format!("ppt-mv-{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let root = std::env::temp_dir().join(&id);
    let b = other.map(|o| o.join(&id)).unwrap_or_else(|| root.join("b"));
    let a = root.join("a");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let j = Journal::open(root.join("app").join("pending.json"));
    Dirs { root, a, b, j }
}
const OLD: u64 = 1_600_000_000;
fn put(p: &Path, data: &[u8]) {
    std::fs::write(p, data).unwrap();
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(OLD);
    File::options().write(true).open(p).unwrap().set_times(std::fs::FileTimes::new().set_modified(t)).unwrap();
}
fn all(d: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| !e.file_name().to_string_lossy().starts_with("._"))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()))
        .collect()
}
/// The photo and its video, 2.5 MB and small.
fn pair(d: &Dirs) -> (Vec<Item>, BTreeMap<String, Vec<u8>>) {
    let big: Vec<u8> = (0..2_500_000u32).map(|x| (x.wrapping_mul(2654435761) >> 24) as u8).collect();
    put(&d.a.join("P.HEIC"), &big);
    put(&d.a.join("P.MOV"), b"the video");
    let items = ["P.HEIC", "P.MOV"].map(|n| Item { from: d.a.join(n), to: d.b.join(n), stamp: stamp(&d.a.join(n)).unwrap() });
    (items.into(), all(&d.a))
}
fn broken() -> io::Result<()> {
    Err(io::Error::other("cable pulled"))
}

#[test]
fn both_files_move_with_their_dates_every_way() {
    for (other, plain) in WAYS {
        let d = dirs("ok");
        let (items, before) = pair(&d);
        let w = watch(other, plain, |_| Ok(()));
        let Moved::Done(s) = move_all(&items, &d.j, &w) else { panic!("{other} {plain}") };
        assert!(all(&d.a).is_empty());
        assert_eq!(all(&d.b), before, "{other} {plain}");
        for (s, it) in s.iter().zip(&items) {
            assert_eq!(s.mtime, OLD as i64 * 1000);
            assert_eq!(s.size, it.stamp.size);
        }
        assert!(d.j.is_empty());
        assert_eq!(w.steps.borrow().iter().any(|s| matches!(s, Step::Compare(..))), other);
    }
}

#[test]
fn a_file_of_the_same_name_is_never_replaced() {
    // The second of the pair is taken: neither moves.
    for (other, plain) in WAYS {
        let d = dirs("taken");
        let (items, before) = pair(&d);
        put(&d.b.join("P.MOV"), b"someone else's");
        let r = move_all(&items, &d.j, &watch(other, plain, |_| Ok(())));
        assert_eq!(r, Moved::Unchanged(Fail::Exists(d.b.join("P.MOV"))));
        assert_eq!(all(&d.a), before);
        assert_eq!(all(&d.b), BTreeMap::from([("P.MOV".to_string(), b"someone else's".to_vec())]));
    }
}

/// The name was free when it was checked, and is taken just before the file would get it.
#[test]
fn a_file_that_appears_in_between_is_not_replaced() {
    for (other, plain) in WAYS {
        for k in 0..2 {
            let d = dirs("race");
            let (items, before) = pair(&d);
            let theirs = items[k].to.clone();
            let at = if other { Step::Publish(k) } else { Step::Rename(k) };
            // (also an empty one: it is not ours either)
            for data in [&b"theirs"[..], b""] {
                std::fs::remove_file(&theirs).ok();
                let w = watch(other, plain, |s| {
                    if s == at {
                        std::fs::write(&theirs, data)?;
                    }
                    Ok(())
                });
                let r = move_all(&items, &d.j, &w);
                assert_eq!(r, Moved::Unchanged(Fail::Exists(theirs.clone())), "{other} {plain} {k}");
                assert_eq!(all(&d.a), before);
                assert_eq!(all(&d.b), BTreeMap::from([(theirs.file_name().unwrap().to_string_lossy().into_owned(), data.to_vec())]));
                assert!(d.j.is_empty());
            }
        }
    }
}

/// Someone writes into the empty file that holds the name: it is theirs then.
#[test]
fn a_name_holder_written_to_is_not_replaced() {
    for other in [false, true] {
        let d = dirs("holder");
        let (items, before) = pair(&d);
        let to = items[0].to.clone();
        let r = move_all(&items, &d.j, &watch(other, true, |s| if s == Step::Reserved { std::fs::write(&to, b"theirs") } else { Ok(()) }));
        assert_eq!(r, Moved::Unchanged(Fail::Exists(to)));
        assert_eq!(all(&d.a), before);
        assert_eq!(all(&d.b), BTreeMap::from([("P.HEIC".to_string(), b"theirs".to_vec())]));
    }
}

/// Every single step fails once: the originals are always whole and nothing half
/// done is left, except where the last step (removing originals) is the one failing.
#[test]
fn a_failure_at_any_step_keeps_the_originals() {
    for (other, plain) in WAYS {
        let probe = dirs("steps");
        let (items, _) = pair(&probe);
        let w = watch(other, plain, |_| Ok(()));
        move_all(&items, &probe.j, &w);
        let steps = w.steps.into_inner().len();
        for n in 0..steps {
            let d = dirs("fail");
            let (items, before) = pair(&d);
            let count = std::cell::Cell::new(0);
            let hit = std::cell::Cell::new(None);
            let w = watch(other, plain, |s| {
                count.set(count.get() + 1);
                if count.get() == n + 1 {
                    hit.set(Some(s));
                    return broken();
                }
                Ok(())
            });
            let r = move_all(&items, &d.j, &w);
            let what = format!("{other} {plain} step {n} {:?}: {r:?}", hit.get());
            match r {
                Moved::Unchanged(Fail::Io(..)) => {
                    assert_eq!(all(&d.a), before, "{what}");
                    assert!(all(&d.b).is_empty(), "{what}");
                }
                // The photo's original is gone already: the pair stays complete there.
                Moved::AlsoAtSource(_, left, _) => {
                    assert_eq!(hit.get(), Some(Step::Unlink(1)), "{what}");
                    assert_eq!(left, [1]);
                    assert_eq!(all(&d.b), before, "{what}");
                    assert_eq!(all(&d.a).into_keys().collect::<Vec<_>>(), ["P.MOV"]);
                }
                _ => panic!("{what}"),
            }
            assert!(d.j.is_empty(), "{what}");
        }
    }
}

#[test]
fn if_it_cannot_be_taken_back_it_says_where_things_are() {
    for plain in [false, true] {
        let d = dirs("split");
        let (items, before) = pair(&d);
        let r = move_all(&items, &d.j, &watch(false, plain, |s| if matches!(s, Step::Rename(1) | Step::Back(_)) { broken() } else { Ok(()) }));
        assert!(matches!(&r, Moved::Split(at, _) if at == &[0]), "{r:?}");
        let mut both = all(&d.a);
        both.extend(all(&d.b));
        assert_eq!(both, before, "nothing lost");
        // Taking back does not replace a file that has the old name meanwhile.
        let d = dirs("back");
        let (items, _) = pair(&d);
        let old = items[0].from.clone();
        let r = move_all(&items, &d.j, &watch(false, plain, |s| match s {
            Step::Rename(1) => std::fs::write(&old, b"new here").and_then(|_| broken()),
            _ => Ok(()),
        }));
        assert!(matches!(r, Moved::Split(..)));
        assert_eq!(all(&d.a)["P.HEIC"], b"new here");
        assert_eq!(all(&d.b).len(), 1);
    }
}

#[test]
fn files_gone_or_changed_since_are_left_alone() {
    for (other, plain) in WAYS {
        let d = dirs("stale");
        let (items, _) = pair(&d);
        std::fs::remove_file(&items[1].from).unwrap();
        assert_eq!(move_all(&items, &d.j, &watch(other, plain, |_| Ok(()))), Moved::Unchanged(Fail::Gone(items[1].from.clone())));
        put(&items[1].from, b"another video");
        assert_eq!(move_all(&items, &d.j, &watch(other, plain, |_| Ok(()))), Moved::Unchanged(Fail::Changed(items[1].from.clone())));
        assert!(all(&d.b).is_empty());
        assert_eq!(all(&d.a).len(), 2);
    }
}

/// The photo is edited while it is copied: the edited original is not removed.
#[test]
fn an_original_changed_during_the_copy_stays() {
    for at in [Step::Compare(0, 0), Step::Publish(1), Step::Unlink(0)] {
        let d = dirs("edited");
        let (items, _) = pair(&d);
        let from = items[0].from.clone();
        let r = move_all(&items, &d.j, &watch(true, false, |s| if s == at { std::fs::write(&from, b"edited") } else { Ok(()) }));
        assert!(matches!(r, Moved::Unchanged(Fail::Changed(_) | Fail::Differs(_))), "{at:?} {r:?}");
        assert_eq!(all(&d.a)["P.HEIC"], b"edited");
        assert_eq!(all(&d.a).len(), 2);
        assert!(all(&d.b).is_empty(), "{at:?}");
    }
}

/// A copy damaged on its way is noticed.
#[test]
fn a_damaged_copy_is_noticed() {
    let d = dirs("damaged");
    let (items, before) = pair(&d);
    let b = d.b.clone();
    let r = move_all(&items, &d.j, &watch(true, false, |s| {
        if s == Step::Compare(0, 0) {
            let t = std::fs::read_dir(&b)?.next().unwrap()?.path();
            let mut data = std::fs::read(&t)?;
            data[2_000_000] ^= 1;
            std::fs::write(&t, data)?;
        }
        Ok(())
    }));
    assert_eq!(r, Moved::Unchanged(Fail::Differs(items[0].from.clone())));
    assert_eq!(all(&d.a), before);
    assert!(all(&d.b).is_empty());
}

#[test]
fn cancelling_a_copy_leaves_nothing_behind() {
    let d = dirs("cancel");
    let (items, before) = pair(&d);
    let r = move_all(&items, &d.j, &watch(true, false, |s| if matches!(s, Step::Copy(0, 1..)) { Err(io::ErrorKind::Interrupted.into()) } else { Ok(()) }));
    assert_eq!(r, Moved::Unchanged(Fail::Cancelled));
    assert_eq!(all(&d.a), before);
    assert!(all(&d.b).is_empty());
}

/// The app is killed in the middle: the next start removes what was half done, and
/// only that.
#[test]
fn leftovers_of_a_crash_are_cleaned_up_later() {
    for (other, at) in [(true, Step::Copy(0, CHUNK as u64)), (true, Step::Publish(1)), (true, Step::Reserved), (false, Step::Reserved)] {
        let d = dirs("crash");
        let (items, before) = pair(&d);
        put(&d.b.join(".ponponthumbs-not-in-the-list.partial"), b"x");
        let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            move_all(&items, &d.j, &watch(other, true, |s| if s == at { std::panic::resume_unwind(Box::new(())) } else { Ok(()) }))
        }));
        assert!(crash.is_err());
        assert_eq!(all(&d.a), before);
        assert!(all(&d.b).len() > 1, "{at:?}");
        let later = Journal::open(d.root.join("app").join("pending.json"));
        assert!(!later.is_empty());
        // The drive is not connected: remembered.
        let away = d.root.join("away");
        std::fs::rename(&d.b, &away).unwrap();
        later.sweep();
        assert!(!later.is_empty());
        std::fs::rename(&away, &d.b).unwrap();
        later.sweep();
        assert!(later.is_empty(), "{at:?}");
        let mut rest = all(&d.b);
        rest.remove(".ponponthumbs-not-in-the-list.partial").expect("not ours to remove");
        // (a copy that already had its name is whole: it stays)
        assert!(rest.iter().all(|(n, data)| before[n] == *data), "{at:?} {:?}", rest.keys());
        assert_eq!(all(&d.a), before);
    }
}

/// An empty photo file moved by way of a name holder is not taken for a leftover.
#[test]
fn an_empty_file_survives_the_clean_up() {
    let d = dirs("empty");
    put(&d.a.join("z.mov"), b"");
    let it = Item { from: d.a.join("z.mov"), to: d.b.join("z.mov"), stamp: stamp(&d.a.join("z.mov")).unwrap() };
    let l = Left::Name { at: it.to.clone(), from: it.from.clone(), size: 0 };
    assert!(matches!(move_all(&[it], &d.j, &watch(false, true, |_| Ok(()))), Moved::Done(_)));
    // As if the app had been killed right after the rename.
    d.j.add(l).unwrap();
    d.j.sweep();
    assert!(d.j.is_empty());
    assert_eq!(all(&d.b).len(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_is_not_moved_and_a_dead_link_holds_its_name() {
    let d = dirs("link");
    let (mut items, _) = pair(&d);
    std::os::unix::fs::symlink(d.root.join("nowhere"), &items[0].to).unwrap();
    for (other, plain) in WAYS {
        assert_eq!(move_all(&items, &d.j, &watch(other, plain, |_| Ok(()))), Moved::Unchanged(Fail::Exists(items[0].to.clone())));
    }
    std::os::unix::fs::symlink(&items[1].from, d.a.join("L.MOV")).unwrap();
    items[1].from = d.a.join("L.MOV");
    assert!(matches!(stamp(&items[1].from), Err(Fail::Changed(_))));
}

fn same_drive(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.metadata().unwrap().dev() == b.metadata().unwrap().dev()
    }
    #[cfg(not(unix))]
    {
        a.components().next() == b.components().next()
    }
}

/// Against real other drives (see `ci.yml`, and disk images on a Mac): a folder on
/// each, separated by `;`. One on this very drive is renamed to, not copied to.
#[test]
fn between_real_drives() {
    let Ok(list) = std::env::var("PPT_OTHER_DRIVES") else { return };
    for other in list.split(';').filter(|s| !s.is_empty()) {
        eprintln!("other drive: {other}");
        let d = dirs_on("real", Some(other.into()));
        let same = same_drive(&d.a, &d.b);
        let (items, before) = pair(&d);
        // There, taken once, there and back.
        put(&items[0].to, b"theirs");
        assert_eq!(move_all(&items, &d.j, &watch(false, false, |_| Ok(()))), Moved::Unchanged(Fail::Exists(items[0].to.clone())));
        assert_eq!(std::fs::read(&items[0].to).unwrap(), b"theirs");
        std::fs::remove_file(&items[0].to).unwrap();
        let theirs = items[1].to.clone();
        let w = watch(false, false, |s| if s == if same { Step::Rename(1) } else { Step::Publish(1) } { std::fs::write(&theirs, b"theirs") } else { Ok(()) });
        assert_eq!(move_all(&items, &d.j, &w), Moved::Unchanged(Fail::Exists(theirs.clone())));
        assert_eq!(all(&d.a), before);
        assert_eq!(all(&d.b).len(), 1);
        std::fs::remove_file(&theirs).unwrap();
        let w = watch(false, false, |_| Ok(()));
        let Moved::Done(s) = move_all(&items, &d.j, &w) else { panic!() };
        assert_eq!(w.steps.borrow().iter().any(|s| matches!(s, Step::Compare(..))), !same, "copied and compared, to another drive");
        assert_eq!(all(&d.b), before);
        assert!(s.iter().all(|s| (s.mtime - OLD as i64 * 1000).abs() <= 2000), "{s:?}");
        // Within that drive (by way of a name holder if it has no exclusive rename).
        let c = d.b.join("c");
        std::fs::create_dir(&c).unwrap();
        let within: Vec<Item> = items.iter().zip(&s).map(|(i, s)| Item { from: i.to.clone(), to: c.join(i.to.file_name().unwrap()), stamp: *s }).collect();
        put(&within[1].to, b"theirs");
        assert_eq!(move_all(&within, &d.j, &watch(false, false, |_| Ok(()))), Moved::Unchanged(Fail::Exists(within[1].to.clone())));
        std::fs::remove_file(&within[1].to).unwrap();
        let theirs = within[1].to.clone();
        let w = watch(false, false, |s| if s == Step::Rename(1) { std::fs::write(&theirs, b"theirs") } else { Ok(()) });
        assert_eq!(move_all(&within, &d.j, &w), Moved::Unchanged(Fail::Exists(theirs.clone())));
        std::fs::remove_file(&theirs).unwrap();
        let w = watch(false, false, |_| Ok(()));
        let Moved::Done(s) = move_all(&within, &d.j, &w) else { panic!() };
        assert!(!w.steps.borrow().iter().any(|s| matches!(s, Step::Compare(..))), "not copied");
        assert_eq!(all(&c), before);
        assert!(s.iter().all(|s| (s.mtime - OLD as i64 * 1000).abs() <= 2000), "{s:?}");
        let back: Vec<Item> = within.iter().zip(&s).zip(&items).map(|((i, s), o)| Item { from: i.to.clone(), to: o.from.clone(), stamp: *s }).collect();
        assert!(matches!(move_all(&back, &d.j, &watch(false, false, |_| Ok(()))), Moved::Done(_)));
        assert_eq!(all(&d.a), before);
        std::fs::remove_dir(&c).unwrap();
        assert!(all(&d.b).is_empty());
        assert!(d.j.is_empty());
    }
}

/// Someone else moves the original away just when its new name was taken: our empty
/// file is not the photo.
#[test]
fn a_name_holder_is_not_taken_for_the_photo() {
    let d = dirs("holder");
    let (items, _) = pair(&d);
    let from = items[0].from.clone();
    let elsewhere = d.root.join("elsewhere.heic");
    let r = move_all(&items[..1], &d.j, &watch(false, true, |s| if s == Step::Reserved { std::fs::rename(&from, &elsewhere) } else { Ok(()) }));
    assert_eq!(r, Moved::Unchanged(Fail::Gone(from.clone())));
    assert!(all(&d.b).is_empty(), "no empty file left");
    assert!(d.j.is_empty());
    assert_eq!(stamp(&elsewhere).unwrap(), items[0].stamp);
}

/// The original went away (someone else deleted it) while its copy was given its
/// name, or later: the copy may be the last one there is. It stays.
#[test]
fn a_copy_stays_if_its_original_is_gone() {
    for plain in [false, true] {
        // Gone just before its copy gets its name; and before the next one does.
        for at in [Step::Publish(0), Step::Publish(1)] {
            let d = dirs("lastcopy");
            let (items, before) = pair(&d);
            let (from, other) = (items[0].from.clone(), items[1].to.clone());
            let r = move_all(&items, &d.j, &watch(true, plain, |s| match s {
                s if s == at => std::fs::remove_file(&from).and_then(|_| if at == Step::Publish(1) { std::fs::write(&other, b"theirs") } else { Ok(()) }),
                _ => Ok(()),
            }));
            assert!(matches!(&r, Moved::Split(there, _) if there == &[0]), "{at:?} {r:?}");
            assert_eq!(all(&d.b)["P.HEIC"], before["P.HEIC"], "{at:?}");
            assert_eq!(all(&d.a)["P.MOV"], before["P.MOV"]);
            assert!(!all(&d.b).keys().any(|n| n.starts_with(TEMP_PREFIX)) && d.j.is_empty());
        }
        // The video is gone and the photo cannot be removed: no copy is taken away.
        let d = dirs("lastvideo");
        let (items, before) = pair(&d);
        let video = items[1].from.clone();
        let r = move_all(&items, &d.j, &watch(true, plain, |s| if s == Step::Unlink(0) { std::fs::remove_file(&video).and_then(|_| broken()) } else { Ok(()) }));
        assert_eq!(all(&d.b), before, "{r:?}");
        assert!(matches!(&r, Moved::AlsoAtSource(_, both, _) if both == &[0]), "{r:?}");
    }
}

/// The rename was done, but its answer was lost: the system asks again and is told that
/// there is no such file. What has the new name is the photo then, the only one there is.
#[test]
fn a_rename_done_but_reported_as_failed_keeps_the_photo() {
    struct Lost(io::ErrorKind);
    impl Watch for Lost {
        fn at(&self, _: Step) -> io::Result<()> {
            Ok(())
        }
        fn no_exclusive(&self) -> bool {
            true
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            std::fs::rename(from, to)?;
            Err(self.0.into())
        }
    }
    for kind in [io::ErrorKind::NotFound, io::ErrorKind::ConnectionReset, io::ErrorKind::TimedOut] {
        let d = dirs("lost");
        let (items, before) = pair(&d);
        let r = move_all(&items, &d.j, &Lost(kind));
        assert!(matches!(r, Moved::Done(_)), "{kind:?} {r:?}");
        assert_eq!(all(&d.b), before, "{kind:?}");
        assert!(all(&d.a).is_empty() && d.j.is_empty());
        d.j.sweep();
        assert_eq!(all(&d.b), before);
    }
}

#[cfg(unix)]
#[test]
fn a_read_only_photo_stays_read_only() {
    for (other, plain) in WAYS {
        let d = dirs("readonly");
        let (items, before) = pair(&d);
        let lock = |p: &Path| std::fs::metadata(p).unwrap().permissions().readonly();
        let mut p = std::fs::metadata(&items[0].from).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&items[0].from, p).unwrap();
        assert!(matches!(move_all(&items, &d.j, &watch(other, plain, |_| Ok(()))), Moved::Done(_)));
        assert_eq!(all(&d.b), before);
        assert_eq!([lock(&items[0].to), lock(&items[1].to)], [true, false], "{other} {plain}");
    }
}
