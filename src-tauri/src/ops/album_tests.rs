//! Only with files made here, in the system's temporary folder. After every copy the
//! originals are looked at again: byte for byte and date for date as they were.

use super::album::*;
use super::tests::{code, setup, D};
use super::*;
use crate::live::tests::jpeg;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

type Tree = BTreeMap<PathBuf, (Vec<u8>, i64)>;
fn tree(p: &Path) -> Tree {
    let mut out = Tree::new();
    for e in std::fs::read_dir(p).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(tree(&p));
        } else {
            out.insert(p.clone(), (std::fs::read(&p).unwrap(), fsmove::stamp(&p).unwrap().mtime));
        }
    }
    out
}
/// root/{a,b} as in `setup`, everything dated 2024; copies go to "out" beside it.
fn album() -> (D, PathBuf) {
    let d = setup();
    std::fs::write(d.p("b/one.jpg"), [jpeg(None), b"another".to_vec()].concat()).unwrap();
    std::fs::write(d.p("a/one.CR3"), b"raw of a").unwrap();
    std::fs::write(d.p("b/r.CR3"), b"raw of b").unwrap();
    for (k, p) in tree(&d.root).keys().enumerate() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_710_000_000 + 1000 * k as u64);
        std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }
    let out = d.base.join("copies");
    std::fs::create_dir(&out).unwrap();
    (d, out)
}
fn pick(d: &D, names: &[&str]) -> Vec<u64> {
    names.iter().map(|n| d.ops.look(&d.p(n)).unwrap().id).collect()
}
fn copy_with(d: &D, ids: &[u64], out: &Path, raws: bool, w: Option<&dyn Watch>) -> CopyOutcome {
    let before = tree(&d.root);
    let plan = d.ops.plan_copy(ids, out).unwrap();
    let o = d.ops.run_copy_with(plan.id, raws, w, &|_, _, _, _| {}).unwrap();
    assert_eq!(tree(&d.root), before, "the originals are as they were");
    assert!(d.ops.journal.is_empty());
    o
}
fn names(out: &Path) -> Vec<String> {
    let mut l: Vec<_> = std::fs::read_dir(out).unwrap().map(|e| name_of(&e.unwrap().path())).collect();
    l.sort();
    l
}
fn states(o: &CopyOutcome) -> Vec<State> {
    o.items.iter().map(|i| i.state).collect()
}
use State::*;

#[test]
fn copies_whole_photos_with_their_dates() {
    let (d, out) = album();
    let looked = d.ops.look(&d.p("a/L.MOV")).unwrap();
    assert_eq!(looked.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["L.JPG", "L.MOV", "L.AAE"], "a Live Photo, asked for by its video");
    let ids = [vec![looked.id], pick(&d, &["b/r.CR3"])].concat();
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    assert_eq!((plan.photos, plan.files, plan.already, plan.renamed.len(), plan.raws.len()), (2, 4, 0, 0, 0));
    assert!(names(&out).is_empty(), "only planned");
    let last = Cell::new((0, 0, 0, 0));
    let o = d.ops.run_copy(plan.id, false, &|a, b, c, e| {
        assert!(a <= b && a >= last.get().0);
        last.set((a, b, c, e))
    });
    let o = o.unwrap();
    assert_eq!((&o.trouble, states(&o), o.files), (&None, vec![Copied, Copied], 4));
    assert_eq!(last.get(), (plan.bytes * 2, plan.bytes * 2, 2, 2));
    for (from, to) in [("a/L.JPG", "L.JPG"), ("a/L.MOV", "L.MOV"), ("a/L.AAE", "L.AAE"), ("b/r.CR3", "r.CR3")] {
        assert_eq!(std::fs::read(d.p(from)).unwrap(), std::fs::read(out.join(to)).unwrap());
        assert!(fsmove::same_time(fsmove::stamp(&d.p(from)).unwrap(), fsmove::stamp(&out.join(to)).unwrap()));
    }
    // A plan works once; numbers nobody gave out do not work.
    assert_eq!(code(d.ops.run_copy(plan.id, false, &|_, _, _, _| {})), "expired");
    assert_eq!(code(d.ops.plan_copy(&[999], &out)), "expired");
    // Only photos in the folder opened can be picked, and only photos.
    assert_eq!(code(d.ops.look(&d.base.join("out").join("o.jpg"))), "outside");
    assert_eq!(code(d.ops.look(&d.p("a/L.AAE"))), "kind");
    assert_eq!(code(d.ops.look(&d.p("a/gone.jpg"))), "gone");
}

#[test]
fn names_that_are_taken_get_a_number() {
    let (d, out) = album();
    // The same name from two folders, a JPEG with its RAW file, and a stranger there.
    std::fs::write(out.join("ONE (2).JPG"), b"stranger").unwrap();
    std::fs::write(out.join("L.MOV"), b"stranger").unwrap();
    let ids = pick(&d, &["a/one.jpg", "b/one.jpg", "a/one.CR3", "a/L.JPG"]);
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    assert_eq!(plan.renamed.len(), 4, "{:?}", plan.renamed);
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!(states(&o), [Copied; 4]);
    // The shot of folder a keeps its name for both files; the other one is 3 (2 is taken,
    // also when written in capitals); the Live Photo is 2 as a whole.
    assert_eq!(names(&out), ["L (2).AAE", "L (2).JPG", "L (2).MOV", "L.MOV", "ONE (2).JPG", "one (3).jpg", "one.CR3", "one.jpg"]);
    assert_eq!(std::fs::read(out.join("one (3).jpg")).unwrap(), std::fs::read(d.p("b/one.jpg")).unwrap());
    assert_eq!(std::fs::read(out.join("L.MOV")).unwrap(), b"stranger");
    assert_eq!(std::fs::read(out.join("ONE (2).JPG")).unwrap(), b"stranger");
    assert_eq!(o.items[1].names, [("one.jpg".to_string(), "one (3).jpg".to_string())]);

    // Once more: all there already, nothing is copied twice.
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    assert_eq!((plan.already, plan.files, plan.bytes), (4, 0, 0), "{plan:?}");
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!((states(&o), o.files, names(&out).len()), (vec![Already; 4], 0, 8));
    // Of the same size and date, but not the same: not taken for it.
    let was = fsmove::stamp(&out.join("one.CR3")).unwrap();
    std::fs::write(out.join("one.CR3"), b"RAW OF A").unwrap();
    std::fs::File::options().write(true).open(out.join("one.CR3")).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(was.mtime as u64)).unwrap();
    let o = copy_with(&d, &ids[2..3], &out, false, None);
    assert_eq!((states(&o), o.items[0].names[0].1.as_str()), (vec![Copied], "one (2).CR3"));
    assert_eq!(std::fs::read(out.join("one.CR3")).unwrap(), b"RAW OF A");
}

/// Into the folder it is in: it is there already.
#[test]
fn to_its_own_folder() {
    let (d, _out) = album();
    let o = copy_with(&d, &pick(&d, &["a/L.JPG"]), &d.p("a"), false, None);
    assert_eq!(states(&o), [Already]);
}

#[test]
fn the_raw_file_beside_only_if_asked_for() {
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg"]);
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    assert_eq!((&plan.raws[..], plan.raw_bytes, plan.files), (&["one.CR3".to_string()][..], 8, 1));
    copy_with(&d, &ids, &out, false, None);
    assert_eq!(names(&out), ["one.jpg"]);
    let o = copy_with(&d, &ids, &out, true, None);
    assert_eq!((states(&o), o.files, names(&out)), (vec![Copied], 1, vec!["one.CR3".to_string(), "one.jpg".to_string()]));
    // In the album itself: not offered.
    let ids = pick(&d, &["a/one.jpg", "a/one.CR3"]);
    assert!(d.ops.plan_copy(&ids, &out).unwrap().raws.is_empty());
}

/// Fails (or does something else) at a step.
struct At<'a>(&'a dyn Fn(Step) -> io::Result<()>);
impl Watch for At<'_> {
    fn at(&self, s: Step) -> io::Result<()> {
        self.0(s)
    }
}

#[test]
fn one_that_fails_leaves_nothing_and_the_others_are_copied() {
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg", "a/L.JPG", "b/one.jpg", "b/r.CR3"]);
    // One deleted, one edited since it was picked.
    std::fs::remove_file(d.p("a/one.jpg")).unwrap();
    std::fs::write(d.p("b/r.CR3"), b"raw of b, edited").unwrap();
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!((&o.trouble, states(&o)), (&None, vec![Failed, Copied, Copied, Copied]));
    assert_eq!((o.items[0].trouble.as_ref().unwrap().code, &o.items[0].names[0].0[..]), ("gone", "one.jpg"));
    assert_eq!(std::fs::read(out.join("r.CR3")).unwrap(), b"raw of b, edited");
    // The Live Photo's video cannot be read: neither half is left there.
    let (d, out) = album();
    let ids = pick(&d, &["a/L.JPG", "a/one.jpg"]);
    let n = Cell::new(0);
    let w = At(&|s| {
        if s == Step::Copy(1, 0) && n.replace(1) == 0 {
            return Err(io::Error::other("bad sector"));
        }
        Ok(())
    });
    let o = copy_with(&d, &ids, &out, false, Some(&w));
    // (An error in our temporary file is the destination's: the rest is not tried.)
    assert_eq!((states(&o), names(&out).len(), o.trouble.unwrap().code), (vec![Failed, Left], 0, "io"));
}

/// Stopped in the middle of the second: the first stays, of the second nothing.
#[test]
fn stopped_full_and_unplugged() {
    for (kind, want, state) in [(io::ErrorKind::Interrupted, "cancelled", Left), (io::ErrorKind::StorageFull, "full", Failed)] {
        for step in [Step::Copy(2, 0), Step::Compare(1, 0), Step::Publish(2)] {
            let (d, out) = album();
            let ids = pick(&d, &["b/r.CR3", "a/L.JPG", "a/one.jpg"]);
            let w = At(&|s| if s == step { Err(kind.into()) } else { Ok(()) });
            let o = copy_with(&d, &ids, &out, false, Some(&w));
            assert_eq!((o.trouble.as_ref().unwrap().code, states(&o)), (want, vec![Copied, state, Left]), "{step:?}");
            assert_eq!(names(&out), ["r.CR3"], "{step:?}");
            // Tried again: the rest.
            let o = copy_with(&d, &ids, &out, false, None);
            assert_eq!(states(&o), [Already, Copied, Copied]);
        }
    }
    // The destination goes away in the middle.
    let (d, out) = album();
    let ids = pick(&d, &["b/r.CR3", "a/L.JPG", "a/one.jpg"]);
    let off = d.base.join("unplugged");
    let w = At(&|s| {
        if s == Step::Compare(1, 0) {
            std::fs::rename(&out, &off).unwrap();
        }
        Ok(())
    });
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    #[cfg(not(windows))] // (a folder with a file open in it cannot be renamed there)
    {
        let o = d.ops.run_copy_with(plan.id, false, Some(&w), &|_, _, _, _| {}).unwrap();
        assert_eq!((o.trouble.unwrap().code, o.items.iter().map(|i| i.state).collect::<Vec<_>>()), ("dest-away", vec![Copied, Failed, Left]));
        // Back again: what was half done is cleaned up the next time.
        std::fs::rename(&off, &out).unwrap();
        assert!(names(&out).iter().any(|n| n.starts_with('.')));
        copy_with(&d, &ids, &out, false, None);
        assert_eq!(names(&out), ["L.AAE", "L.JPG", "L.MOV", "one.jpg", "r.CR3"]);
    }
    let _ = (plan, w);
    std::fs::remove_dir_all(&out).unwrap();
    assert_eq!(code(d.ops.plan_copy(&ids, &out)), "away");
}

/// The folder (or drive) of the originals is gone: said for each, the others are copied.
#[test]
fn originals_away() {
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg", "a/L.JPG", "b/one.jpg"]);
    std::fs::rename(d.p("a"), d.p("c")).unwrap();
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!(states(&o), [Failed, Failed, Copied]);
    assert!(o.items[..2].iter().all(|i| i.trouble.as_ref().is_some_and(|t| t.code == "away" && t.names == ["a"])));
}

/// The cancel button, for real (between two photos and within one).
#[test]
fn cancelled_by_the_user() {
    let (d, out) = album();
    let ids = pick(&d, &["a/L.JPG", "b/one.jpg"]);
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    let seen = RefCell::new(vec![]);
    let o = d.ops.run_copy(plan.id, false, &|_, _, n, _| {
        seen.borrow_mut().push(n);
        if n == 2 {
            d.ops.cancel();
        }
    });
    let o = o.unwrap();
    assert_eq!((o.trouble.as_ref().unwrap().code, states(&o)), ("cancelled", vec![Copied, Left]));
    assert_eq!(names(&out), ["L.AAE", "L.JPG", "L.MOV"]);
}

/// A photo moved here is still in the album; one moved and put back, too.
#[test]
fn follows_photos_moved_here() {
    let (d, out) = album();
    std::fs::create_dir(d.p("c")).unwrap();
    let ids = pick(&d, &["a/L.JPG", "a/one.jpg"]);
    let mv = |f: &str, raws| {
        let plan = d.ops.plan_move(&d.p(f), (None, None), &d.p("c")).unwrap();
        d.ops.run(plan.id, raws, &|_, _| {}).unwrap()
    };
    mv("a/L.MOV", false);
    mv("a/one.jpg", true);
    d.ops.undo(&|_, _| {}).unwrap();
    let o = copy_with(&d, &ids, &out, true, None);
    assert_eq!(states(&o), [Copied, Copied]);
    assert_eq!(names(&out), ["L.AAE", "L.JPG", "L.MOV", "one.CR3", "one.jpg"]);
}

/// One operation at a time, also with moving.
#[test]
fn not_while_something_else_runs() {
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg"]);
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    let mv = d.ops.plan_move(&d.p("a/L.JPG"), (None, None), &d.p("b")).unwrap();
    d.ops
        .run_copy(plan.id, false, &|_, _, _, _| {
            assert_eq!(code(d.ops.run(mv.id, false, &|_, _| {})), "busy");
        })
        .unwrap();
    assert!(d.has("a/L.JPG"));
}

/// To another drive, as the tests of moving (`PPT_OTHER_DRIVES`).
#[test]
fn to_other_drives() {
    for base in std::env::var("PPT_OTHER_DRIVES").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
        let (d, _) = album();
        let out = Path::new(base).join(format!("ppt-album-{}", std::process::id()));
        std::fs::create_dir(&out).unwrap();
        assert!(fsmove::free_space(&out).is_some_and(|n| n > 0), "{base}");
        let ids = pick(&d, &["a/L.JPG", "a/one.jpg", "b/one.jpg", "b/r.CR3"]);
        let o = copy_with(&d, &ids, &out, true, None);
        assert_eq!((&o.trouble, states(&o)), (&None, vec![Copied; 4]), "{base} {o:?}");
        let there = names(&out);
        assert_eq!(states(&copy_with(&d, &ids, &out, true, None)), [Already; 4], "{base}");
        // A small drive: filled up. What fits is there, of the rest nothing.
        if let Some(free) = fsmove::free_space(&out).filter(|&n| n < 64 << 20) {
            std::fs::write(d.p("a/big.jpg"), vec![7u8; free as usize + 4096]).unwrap();
            let ids = pick(&d, &["a/one.jpg", "a/big.jpg", "b/one.jpg"]);
            assert!(d.ops.plan_copy(&ids, &out).unwrap().bytes > free);
            let o = copy_with(&d, &ids, &out, false, None);
            assert_eq!((states(&o), o.trouble.unwrap().code), (vec![Already, Failed, Left], "full"), "{base}");
            assert_eq!(names(&out), there, "{base}");
        }
        std::fs::remove_dir_all(&out).unwrap();
        assert_eq!(there.iter().filter(|n| !n.starts_with("._")).count(), 7, "{base} {there:?}");
    }
    assert!(fsmove::free_space(&std::env::temp_dir()).is_some_and(|n| n > 0) || !cfg!(any(windows, target_os = "macos")));
}
