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
    // Of the same size and date, but not the same: said to be there, but not taken for it.
    let was = fsmove::stamp(&out.join("one.CR3")).unwrap();
    std::fs::write(out.join("one.CR3"), b"RAW OF A").unwrap();
    std::fs::File::options().write(true).open(out.join("one.CR3")).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(was.mtime as u64)).unwrap();
    assert_eq!(d.ops.plan_copy(&ids[2..3], &out).unwrap().already, 1);
    let o = copy_with(&d, &ids[2..3], &out, false, None);
    assert_eq!((states(&o), o.items[0].names[0].1.as_str()), (vec![Copied], "one (4).CR3"), "2 and 3 are others' JPEGs");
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
    // (The destination itself is well: the others are copied.)
    assert_eq!((states(&o), names(&out), &o.trouble), (vec![Failed, Copied], vec!["one.jpg".to_string()], &None));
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

/// `f` on a thread of its own: it has to end by itself (the copy would else hang the app,
/// and "stop" with it).
fn ends<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap_or_else(|_| panic!("{what}: does not end"))
}

/// Names so long that no number fits behind them: cut, the same for all of one shot.
#[test]
fn long_names_get_a_number_too() {
    for (stem, kind) in [("a".repeat(251), "255 letters"), ("a".repeat(248), "252"), ("あ".repeat(83), "Japanese")] {
        ends(kind, move || {
            let (d, out) = album();
            let (jpg, raw) = (format!("{stem}.jpg"), format!("{stem}.CR3"));
            std::fs::write(d.p("a").join(&jpg), jpeg(None)).unwrap();
            std::fs::write(d.p("a").join(&raw), b"raw of it").unwrap();
            std::fs::write(out.join(&jpg), b"stranger").unwrap();
            let ids = pick(&d, &[&format!("a/{jpg}"), &format!("a/{raw}")]);
            let o = copy_with(&d, &ids, &out, false, None);
            assert_eq!(states(&o), [Copied, Copied], "{kind} {o:?}");
            let (a, b) = (&o.items[0].names[0].1, &o.items[1].names[0].1);
            assert!(a.ends_with(" (2).jpg") && b.ends_with(" (2).CR3") && a[..a.len() - 4] == b[..b.len() - 4], "{a} {b}");
            assert_eq!(std::fs::read(out.join(&jpg)).unwrap(), b"stranger");
            assert_eq!(states(&copy_with(&d, &ids, &out, false, None)), [Already, Already], "{kind}");
            assert_eq!(names(&out).len(), 3);
        });
    }
}

/// A folder that lists its names but does not say what they are: said, not tried for ever.
#[cfg(unix)]
#[test]
fn a_destination_that_answers_with_errors() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    for (taken, m) in [(false, 0o444), (true, 0o444), (false, 0o555), (true, 0o555)] {
        ends(&format!("{taken} {m:o}"), move || {
            let (d, out) = album();
            if taken {
                std::fs::write(out.join("one.jpg"), b"stranger").unwrap();
            }
            let ids = pick(&d, &["a/one.jpg", "b/r.CR3"]);
            mode(&out, m);
            let r = d.ops.plan_copy(&ids, &out).and_then(|p| d.ops.run_copy(p.id, false, &|_, _, _, _| {}));
            mode(&out, 0o755);
            let code = match r {
                Err(t) => t.code,
                Ok(o) => {
                    assert_eq!(states(&o), [Failed, Left]);
                    o.trouble.unwrap().code
                }
            };
            assert_eq!(code, "io");
            assert_eq!(names(&out).len(), taken as usize);
        });
    }
}

/// Edited since it was picked, and more belongs to it now: all of it is copied, that is
/// said, and the others follow.
#[test]
fn more_files_than_when_it_was_picked() {
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg", "a/L.JPG"]);
    std::fs::write(d.p("a/one.jpg"), [jpeg(None), b"edited".to_vec()].concat()).unwrap();
    std::fs::write(d.p("a/one.AAE"), b"<new/>").unwrap();
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    // (With the real watch: it counts by file.)
    let (last, on) = (Cell::new(0), Cell::new(true));
    let o = d.ops.run_copy(plan.id, false, &|a, b, _, _| on.set(on.get() && a <= b && a >= last.replace(a)));
    let o = o.unwrap();
    assert!(on.get(), "progress goes on only");
    assert_eq!((&o.trouble, states(&o)), (&None, vec![Copied, Copied]));
    assert_eq!(names(&out), ["L.AAE", "L.JPG", "L.MOV", "one.AAE", "one.jpg"]);
    assert_eq!(note(&o, 0), [("changed", "one.jpg"), ("added", "one.AAE")]);
    assert!(o.items[1].notes.is_empty());
}
fn note(o: &CopyOutcome, k: usize) -> Vec<(&str, &str)> {
    o.items[k].notes.iter().map(|n| (n.code, n.names[0].as_str())).collect()
}

/// The same without a change to the photo itself.
#[test]
fn files_that_came_after_picking() {
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg", "b/one.jpg", "b/r.CR3"]);
    std::fs::write(d.p("a/one.AAE"), b"<new/>").unwrap();
    std::fs::write(d.p("b/one.CR3"), b"new raw").unwrap();
    std::fs::write(d.p("b/r.CR3"), b"quite another one").unwrap();
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!((&o.trouble, states(&o)), (&None, vec![Copied; 3]));
    assert_eq!((note(&o, 0), note(&o, 1), note(&o, 2)), (vec![("added", "one.AAE")], vec![("raw", "one.CR3")], vec![("changed", "r.CR3")]));
    assert_eq!(names(&out), ["one (2).jpg", "one.AAE", "one.jpg", "r.CR3"]);
    // "With the RAW files": then the new one, too. One gone meanwhile is said, and does not
    // keep its photo from being copied.
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg", "b/one.jpg"]);
    std::fs::write(d.p("b/one.CR3"), b"new raw").unwrap();
    std::fs::remove_file(d.p("a/one.CR3")).unwrap();
    let o = copy_with(&d, &ids, &out, true, None);
    assert_eq!((states(&o), note(&o, 0), note(&o, 1)), (vec![Copied; 2], vec![("raw-gone", "one.CR3")], vec![("added", "one.CR3")]));
    assert_eq!(names(&out), ["one (2).CR3", "one (2).jpg", "one.jpg"]);
}

/// What is there under the same name with another ending looks like it belongs together:
/// a number then, unless it does.
#[test]
fn not_beside_a_stranger_of_the_same_name() {
    for other in ["one.CR3", "ONE.aae", "one.mov", "one.heic"] {
        let (d, out) = album();
        std::fs::write(out.join(other), b"stranger").unwrap();
        let ids = pick(&d, &["a/one.jpg"]);
        assert_eq!(d.ops.plan_copy(&ids, &out).unwrap().renamed, [("one.jpg".to_string(), "one (2).jpg".to_string())], "{other}");
        copy_with(&d, &ids, &out, false, None);
        assert_eq!(states(&copy_with(&d, &ids, &out, false, None)), [Already]);
        assert_eq!(names(&out).len(), 2);
    }
    // A text of that name is none of ours; and the RAW file copied after its JPEG (or
    // before) belongs to it.
    for order in [["a/one.jpg", "a/one.CR3"], ["a/one.CR3", "a/one.jpg"]] {
        let (d, out) = album();
        std::fs::write(out.join("one.txt"), b"notes").unwrap();
        for n in order {
            copy_with(&d, &pick(&d, &[n]), &out, false, None);
        }
        assert_eq!(names(&out), ["one.CR3", "one.jpg", "one.txt"]);
    }
}

#[test]
fn what_is_said_when_an_original_goes() {
    // Its copy from before is there: still "gone", not an error in English.
    let (d, out) = album();
    let ids = pick(&d, &["a/one.jpg", "b/r.CR3"]);
    copy_with(&d, &ids, &out, false, None);
    std::fs::remove_file(d.p("a/one.jpg")).unwrap();
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!((states(&o), o.items[0].trouble.as_ref().unwrap().code), (vec![Failed, Already], "gone"));
    // One half goes while the copies get their names: its copy stays, and is named.
    let (d, out) = album();
    let ids = pick(&d, &["a/L.JPG"]);
    let w = At(&|s| {
        if s == Step::Publish(1) {
            std::fs::remove_file(d.p("a/L.JPG")).unwrap();
            return Err(io::Error::other("no"));
        }
        Ok(())
    });
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    let o = d.ops.run_copy_with(plan.id, false, Some(&w), &|_, _, _, _| {}).unwrap();
    assert_eq!((states(&o), &o.items[0].stays[..], names(&out)), (vec![Failed], &["L.JPG".to_string()][..], vec!["L.JPG".to_string()]));
}

/// "Stop" also while names are tried.
#[test]
fn many_names_taken() {
    let (d, out) = album();
    for n in 1..=300 {
        std::fs::write(out.join(if n == 1 { "one.jpg".into() } else { format!("one ({n}).jpg") }), format!("{n}")).unwrap();
    }
    let ids = pick(&d, &["a/one.jpg"]);
    let o = copy_with(&d, &ids, &out, false, None);
    assert_eq!(o.items[0].names[0].1, "one (301).jpg");
}

/// A part of the photo that was ticked goes, or is another one now: the rest is copied,
/// and what is not there is named.
#[test]
fn a_part_that_went_after_picking_is_named() {
    // The video deleted. (Also when a copy of all of it is there from before.)
    for before in [false, true] {
        let (d, out) = album();
        let ids = pick(&d, &["a/L.MOV", "a/one.jpg"]);
        if before {
            copy_with(&d, &ids, &out, false, None);
        }
        std::fs::remove_file(d.p("a/L.MOV")).unwrap();
        let o = copy_with(&d, &ids, &out, false, None);
        assert_eq!((&o.trouble, states(&o)), (&None, vec![if before { Already } else { Copied }; 2]));
        assert_eq!((note(&o, 0), note(&o, 1)), (vec![("gone", "L.MOV")], vec![]));
        assert_eq!(out.join("L.MOV").exists(), before);
    }
    // Another video under its name, or the photo itself another one; the video stays beside.
    for (what, with) in [("a/L.MOV", crate::live::tests::mov(Some("00000000-0000-4000-8000-000000000000"))), ("a/L.MOV", b"no video".to_vec()), ("a/L.JPG", jpeg(None))] {
        let (d, out) = album();
        let ids = pick(&d, &["a/L.JPG"]);
        std::fs::write(d.p(what), &with).unwrap();
        let o = copy_with(&d, &ids, &out, false, None);
        assert_eq!(states(&o), [Copied]);
        assert!(note(&o, 0).contains(&("apart", "L.MOV")), "{what} {:?}", o.items[0].notes);
        assert_eq!(names(&out), ["L.AAE", "L.JPG"]);
    }
    // The edits deleted, and something new beside it (so it is looked at before the copy).
    let (d, out) = album();
    let ids = pick(&d, &["a/L.JPG"]);
    std::fs::remove_file(d.p("a/L.AAE")).unwrap();
    std::fs::write(d.p("a/L.CR3"), b"new raw").unwrap();
    // ... and the video while it is copied: both are named.
    let w = At(&|s| {
        if s == Step::Copy(0, 0) {
            std::fs::remove_file(d.p("a/L.MOV")).ok();
        }
        Ok(())
    });
    let plan = d.ops.plan_copy(&ids, &out).unwrap();
    let o = d.ops.run_copy_with(plan.id, false, Some(&w), &|_, _, _, _| {}).unwrap();
    assert_eq!(states(&o), [Copied]);
    let gone = o.items[0].notes.iter().find(|n| n.code == "gone").unwrap();
    assert_eq!(gone.names, ["L.MOV", "L.AAE"]);
    assert_eq!(names(&out), ["L.JPG"]);
}

/// However many fail one after another: as long as the place takes files, the rest is tried.
#[test]
fn many_that_fail_do_not_stop_the_others() {
    let (d, out) = album();
    for k in 0..6 {
        std::fs::write(d.p(&format!("a/p{k}.jpg")), [jpeg(None), vec![k; 5]].concat()).unwrap();
    }
    let ids = pick(&d, &["a/p0.jpg", "a/p1.jpg", "a/p2.jpg", "a/p3.jpg", "a/p4.jpg", "a/p5.jpg"]);
    let n = Cell::new(0);
    let w = At(&|s| {
        if s == Step::Copy(0, 0) && n.replace(n.get() + 1) < 4 {
            return Err(io::Error::other("not this name"));
        }
        Ok(())
    });
    let o = copy_with(&d, &ids, &out, false, Some(&w));
    assert_eq!((&o.trouble, states(&o)), (&None, vec![Failed, Failed, Failed, Failed, Copied, Copied]));
    assert_eq!(names(&out), ["p4.jpg", "p5.jpg"]);
}
