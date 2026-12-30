//! Only with files made here, in the system's temporary folder.

use super::*;
use crate::live::tests::{jpeg, mov};
use std::cell::Cell;

const ID: &str = "6F1E8F2C-0000-4000-8000-0123456789AB";

pub(super) struct D {
    pub base: PathBuf,
    pub root: PathBuf,
    pub ops: Ops,
}
impl Drop for D {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.base).ok();
    }
}
impl D {
    pub fn p(&self, s: &str) -> PathBuf {
        s.split('/').fold(self.root.clone(), |p, x| p.join(x))
    }
    pub fn has(&self, s: &str) -> bool {
        self.p(s).exists()
    }
    fn plan_move(&self, a: &str, b: &str) -> Result<PlanOut, Trouble> {
        self.ops.plan_move(&self.p(a), (None, None), &self.p(b))
    }
    fn do_move(&self, a: &str, b: &str) -> Outcome {
        self.ops.run(self.plan_move(a, b).unwrap().id, false, &|_, _| {}).unwrap()
    }
}
/// root/{a,b}: a/L.JPG + L.MOV + L.AAE (a Live Photo), a/one.jpg. Next to root: "out".
pub(super) fn setup() -> D {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let base = std::env::temp_dir().join(format!("ppt-ops-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let root = base.join("photos");
    for d in ["photos/a", "photos/b", "out"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    std::fs::write(root.join("a").join("L.JPG"), jpeg(Some(ID))).unwrap();
    std::fs::write(root.join("a").join("L.MOV"), mov(Some(ID))).unwrap();
    std::fs::write(root.join("a").join("L.AAE"), b"<x/>").unwrap();
    std::fs::write(root.join("a").join("one.jpg"), jpeg(None)).unwrap();
    std::fs::write(base.join("out").join("o.jpg"), jpeg(None)).unwrap();
    let ops = Ops::new(&base.join("app"));
    ops.set_root(&root);
    D { base, root, ops }
}
pub(super) fn code<T: std::fmt::Debug>(r: Result<T, Trouble>) -> &'static str {
    r.unwrap_err().code
}

#[test]
fn a_live_photo_moves_and_comes_back_whole() {
    let d = setup();
    // Asked for by its video: the same three files.
    let plan = d.plan_move("a/L.MOV", "b").unwrap();
    assert_eq!(plan.files.iter().map(|f| (f.name.as_str(), f.role)).collect::<Vec<_>>(), [("L.JPG", Role::Photo), ("L.MOV", Role::Video), ("L.AAE", Role::Edits)]);
    assert!(d.has("a/L.JPG"), "only planned");
    let o = d.ops.run(plan.id, false, &|_, _| {}).unwrap();
    assert_eq!((o.trouble, o.moved.len(), o.undo), (None, 3, true));
    assert!(["b/L.JPG", "b/L.MOV", "b/L.AAE"].iter().all(|f| d.has(f)) && !d.has("a/L.JPG") && d.has("a/one.jpg"));
    // A plan works once.
    assert_eq!(code(d.ops.run(plan.id, false, &|_, _| {})), "expired");

    let o = d.ops.undo(&|_, _| {}).unwrap();
    assert_eq!((o.trouble, o.moved.len(), o.undo), (None, 3, false));
    assert!(["a/L.JPG", "a/L.MOV", "a/L.AAE"].iter().all(|f| d.has(f)) && !d.has("b/L.JPG"));
    assert_eq!(code(d.ops.undo(&|_, _| {})), "nothing");
}

/// JPEG + RAW of the same name: the RAW file stays unless it is asked for, and is always
/// named in the plan.
#[test]
fn the_raw_file_beside_goes_only_if_asked_for() {
    let d = setup();
    let raw = |s: &str| std::fs::write(d.p(s), b"raw").unwrap();
    raw("a/one.CR3");
    let plan = d.plan_move("a/one.jpg", "b").unwrap();
    assert_eq!((plan.files.len(), &plan.raws[..], &plan.raws_taken[..], plan.left.len()), (1, &["one.CR3".to_string()][..], &[][..], 0));
    d.ops.run(plan.id, false, &|_, _| {}).unwrap();
    assert!(d.has("b/one.jpg") && d.has("a/one.CR3") && !d.has("b/one.CR3"));
    d.ops.undo(&|_, _| {}).unwrap();
    // Together, and back together.
    let plan = d.plan_move("a/one.jpg", "b").unwrap();
    let o = d.ops.run(plan.id, true, &|_, _| {}).unwrap();
    assert_eq!((o.trouble, o.moved.len()), (None, 2));
    assert!(d.has("b/one.jpg") && d.has("b/one.CR3") && !d.has("a/one.CR3"));
    d.ops.undo(&|_, _| {}).unwrap();
    assert!(d.has("a/one.jpg") && d.has("a/one.CR3"));
    // The name of the RAW file is taken over there: said before, and nothing is replaced.
    raw("b/one.CR3");
    let plan = d.plan_move("a/one.jpg", "b").unwrap();
    assert_eq!(plan.raws_taken, ["one.CR3"]);
    let o = d.ops.run(plan.id, true, &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.moved.len()), ("exists", 0));
    assert!(d.has("a/one.jpg") && d.has("a/one.CR3") && !d.has("b/one.jpg"));
    // The RAW file by itself: the photo beside it is only named.
    let plan = d.plan_move("a/one.CR3", "b");
    assert_eq!(code(plan), "exists");
    std::fs::remove_file(d.p("b/one.CR3")).unwrap();
    let plan = d.plan_move("a/one.CR3", "b").unwrap();
    assert_eq!((plan.files[0].role, &plan.left[..], plan.raws.len()), (Role::Raw, &["one.jpg".to_string()][..], 0));

    // Deleting: the same; the RAW file goes last.
    let gone = std::cell::RefCell::new(Vec::new());
    let bin = |p: &Path| {
        gone.borrow_mut().push(name_of(p));
        std::fs::remove_file(p).map_err(|e| Refused::Failed(e.to_string()))
    };
    let del = || d.ops.plan_delete_with(&d.p("a/one.jpg"), (None, None), |_| Bin::Yes).unwrap();
    assert_eq!(del().raws, ["one.CR3"]);
    d.ops.run_with(del().id, true, None, &bin, &|_, _| {}).unwrap();
    assert_eq!(*gone.borrow(), ["one.jpg", "one.CR3"]);
    std::fs::write(d.p("a/one.jpg"), jpeg(None)).unwrap();
    raw("a/one.CR3");
    // The trash refuses them all: the photo first, so nothing has been touched, and the
    // next question is the other one.
    let o = d.ops.run_with(del().id, true, None, &|_| Err(Refused::NoBin), &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.removed.len()), ("no-bin", 0));
    assert!(del().forever);
    d.ops.run_with(del().id, false, None, &|_| panic!("not the trash"), &|_, _| {}).unwrap();
    assert!(!d.has("a/one.jpg") && d.has("a/one.CR3"));
}

#[test]
fn undo_does_not_replace_and_can_be_tried_again() {
    let d = setup();
    d.do_move("a/L.JPG", "b");
    std::fs::write(d.p("a/L.MOV"), b"new").unwrap();
    let o = d.ops.undo(&|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.undo), ("exists", true));
    assert_eq!(std::fs::read(d.p("a/L.MOV")).unwrap(), b"new");
    assert!(d.has("b/L.JPG") && d.has("b/L.MOV") && !d.has("a/L.JPG"));
    std::fs::remove_file(d.p("a/L.MOV")).unwrap();
    assert_eq!(d.ops.undo(&|_, _| {}).unwrap().trouble, None);
    assert!(d.has("a/L.JPG") && d.has("a/L.MOV"));
    // The photo was edited at its new place: not taken back.
    d.do_move("a/one.jpg", "b");
    std::fs::write(d.p("b/one.jpg"), b"edited").unwrap();
    assert_eq!(d.ops.undo(&|_, _| {}).unwrap().trouble.unwrap().code, "changed");
    assert!(d.has("b/one.jpg"));
}

#[test]
fn a_taken_name_stops_all_of_it() {
    let d = setup();
    std::fs::write(d.p("b/L.MOV"), b"other").unwrap();
    let t = d.plan_move("a/L.JPG", "b").unwrap_err();
    assert_eq!((t.code, t.names), ("exists", vec!["L.MOV".to_string()]));
    // Taken after the question was shown.
    std::fs::remove_file(d.p("b/L.MOV")).unwrap();
    let plan = d.plan_move("a/L.JPG", "b").unwrap();
    std::fs::write(d.p("b/L.MOV"), b"other").unwrap();
    let o = d.ops.run(plan.id, false, &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.moved.len(), o.kept.len()), ("exists", 0, 3));
    assert!(d.has("a/L.JPG") && d.has("a/L.MOV") && !d.has("b/L.JPG"));
    assert_eq!(std::fs::read(d.p("b/L.MOV")).unwrap(), b"other");
}

#[test]
fn only_photos_inside_the_folder_opened() {
    let d = setup();
    let out = d.base.join("out");
    let any = (None, None);
    assert_eq!(code(d.ops.plan_delete(&out.join("o.jpg"), any, false)), "outside");
    assert_eq!(code(d.ops.plan_move(&out.join("o.jpg"), any, &d.p("b"))), "outside");
    assert_eq!(code(d.ops.plan_move(&d.p("a/one.jpg"), any, &out)), "outside");
    assert_eq!(code(d.ops.plan_delete(&d.p("a/../../out/o.jpg"), any, false)), "outside");
    assert_eq!(code(d.ops.plan_delete(Path::new("a/one.jpg"), any, false)), "outside");
    assert_eq!(code(d.plan_move("a/one.jpg", "a")), "same");
    std::fs::write(d.p("a/notes.txt"), b"x").unwrap();
    assert_eq!(code(d.ops.plan_delete(&d.p("a/notes.txt"), any, false)), "kind");
    assert_eq!(code(d.ops.plan_delete(&d.p("a"), any, false)), "kind");
    std::fs::create_dir(d.p("a/dir.jpg")).unwrap();
    assert_eq!(code(d.ops.plan_delete(&d.p("a/dir.jpg"), any, false)), "changed");
    assert_eq!(code(Ops::new(&d.base).plan_delete(&d.p("a/one.jpg"), any, false)), "outside", "no folder opened");
    // Links that lead out of it.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&out, d.p("link")).unwrap();
        assert_eq!(code(d.ops.plan_delete(&d.p("link/o.jpg"), any, false)), "outside");
        assert_eq!(code(d.plan_move("a/one.jpg", "link")), "outside");
        std::os::unix::fs::symlink(out.join("o.jpg"), d.p("a/ln.jpg")).unwrap();
        assert_eq!(code(d.ops.plan_delete(&d.p("a/ln.jpg"), any, false)), "changed");
        // The folder becomes a link after the question.
        let plan = d.plan_move("a/one.jpg", "b").unwrap();
        std::fs::remove_dir(d.p("b")).unwrap();
        std::os::unix::fs::symlink(&out, d.p("b")).unwrap();
        assert_eq!(code(d.ops.run(plan.id, false, &|_, _| {})), "outside");
    }
    assert!(d.has("a/one.jpg") && out.join("o.jpg").exists());
}

#[test]
fn an_old_list_is_noticed() {
    let d = setup();
    let p = d.p("a/one.jpg");
    let s = fsmove::stamp(&p).unwrap();
    assert!(d.ops.plan_delete(&p, (Some(s.size), Some(s.mtime)), false).is_ok());
    assert_eq!(code(d.ops.plan_delete(&p, (Some(s.size + 1), None), false)), "changed");
    assert_eq!(code(d.ops.plan_delete(&p, (None, Some(s.mtime - 1)), false)), "changed");
    assert_eq!(code(d.ops.plan_delete(&d.p("a/no.jpg"), (None, None), false)), "gone");
    assert_eq!(code(d.ops.plan_delete(&d.p("no/no.jpg"), (None, None), false)), "away");
    // Changed between the question and the answer: not deleted, not moved.
    let plan = d.ops.plan_delete_with(&p, (None, None), |_| Bin::No).unwrap();
    std::fs::write(&p, b"edited meanwhile").unwrap();
    let o = d.ops.run(plan.id, false, &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.removed.len()), ("changed", 0));
    let plan = d.plan_move("a/L.JPG", "b").unwrap();
    std::fs::remove_file(d.p("a/L.AAE")).unwrap();
    let o = d.ops.run(plan.id, false, &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.moved.len()), ("gone", 0));
    assert!(p.exists() && d.has("a/L.JPG") && d.has("a/L.MOV"));
}

/// The trash refuses: nothing is deleted. Deleting for good is a new plan, which says so.
#[test]
fn never_from_the_trash_to_deleting_for_good_by_itself() {
    let d = setup();
    let p = d.p("a/L.JPG");
    let any = (None, None);
    let maybe = |_: &Path| Bin::Maybe;
    let plan = d.ops.plan_delete_with(&p, any, maybe).unwrap();
    assert!(!plan.forever);
    let o = d.ops.run_with(plan.id, false, None, &|_| Err(Refused::NoBin), &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.removed.len(), o.kept.len()), ("no-bin", 0, 3));
    assert!(d.has("a/L.JPG") && d.has("a/L.MOV") && d.has("a/L.AAE"));
    assert_eq!(d.ops.refused.lock().unwrap().len(), 1);
    // Another photo is still offered the trash; this one now for good, if asked.
    assert!(!d.ops.plan_delete_with(&d.p("a/one.jpg"), any, maybe).unwrap().forever);
    let plan = d.ops.plan_delete_with(&p, any, maybe).unwrap();
    assert!(plan.forever && plan.refused == ["L.MOV"] && d.has("a/L.JPG"));
    let o = d.ops.run_with(plan.id, false, None, &|p| if p.ends_with("L.MOV") { panic!("refused before") } else { Err(Refused::NoBin) }, &|_, _| {}).unwrap();
    assert_eq!((o.trouble, o.removed.len(), o.trashed.len()), (None, 3, 0));
    assert!(!d.has("a/L.JPG") && !d.has("a/L.MOV") && !d.has("a/L.AAE") && d.has("a/one.jpg"));

    // Any other failure of the trash: the trash again next time.
    let p = d.p("a/one.jpg");
    let plan = d.ops.plan_delete_with(&p, any, maybe).unwrap();
    let o = d.ops.run_with(plan.id, false, None, &|_| Err(Refused::Failed("no".into())), &|_, _| {}).unwrap();
    assert_eq!(o.trouble.unwrap().code, "io");
    assert!(p.exists() && !d.ops.plan_delete_with(&p, any, maybe).unwrap().forever);
    // Says it did, but the file is there.
    let plan = d.ops.plan_delete_with(&p, any, maybe).unwrap();
    let o = d.ops.run_with(plan.id, false, None, &|_| Ok(()), &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.kept.len()), ("io", 1));
    // Where there is no trash it is for good from the start.
    let plan = d.ops.plan_delete_with(&p, any, |_| Bin::No).unwrap();
    assert!(plan.forever && plan.refused.is_empty());
    d.ops.run_with(plan.id, false, None, &|_| panic!("not the trash"), &|_, _| {}).unwrap();
    assert!(!p.exists());
}

/// One of the pair fails: the photo is the last to go, so it is the one that stays.
#[test]
fn if_one_of_a_live_photo_cannot_be_deleted() {
    for fail_at in 0..3 {
        let d = setup();
        let plan = d.ops.plan_delete_with(&d.p("a/L.JPG"), (None, None), |_| Bin::Maybe).unwrap();
        let n = Cell::new(0);
        let bin = |p: &Path| {
            n.set(n.get() + 1);
            if n.get() == fail_at + 1 {
                return Err(Refused::Failed("no".into()));
            }
            std::fs::remove_file(p).map_err(|e| Refused::Failed(e.to_string()))
        };
        let o = d.ops.run_with(plan.id, false, None, &bin, &|_, _| {}).unwrap();
        assert_eq!(n.get(), fail_at + 1, "stops there");
        assert_eq!((o.removed.len(), o.kept.len()), (fail_at, 3 - fail_at));
        assert!(d.has("a/L.JPG"));
        assert_eq!((d.has("a/L.MOV"), d.has("a/L.AAE")), (fail_at < 1, fail_at < 2));
    }
}

#[test]
fn one_at_a_time() {
    let d = setup();
    let plan = d.plan_move("a/one.jpg", "b").unwrap();
    let b = d.ops.start().unwrap();
    assert_eq!(code(d.ops.run(plan.id, false, &|_, _| {})), "busy");
    assert_eq!(code(d.ops.undo(&|_, _| {})), "busy");
    // Closing the window meanwhile: held once for each operation.
    assert_eq!([d.ops.hold_closing(), d.ops.hold_closing()], [true, false]);
    drop(b);
    assert!(!d.ops.hold_closing());
    drop(d.ops.start().unwrap());
    let b = d.ops.start().unwrap();
    assert!(d.ops.hold_closing());
    drop(b);
    assert_eq!(d.ops.run(plan.id, false, &|_, _| {}).unwrap().trouble, None, "the plan is still good");
}

/// Another drive, cancelled half way, then for real: progress runs up to the end.
#[test]
fn a_copy_can_be_cancelled() {
    struct Other<'a>(Real<'a>);
    impl Watch for Other<'_> {
        fn at(&self, s: Step) -> io::Result<()> {
            self.0.at(s)
        }
        fn other_drive(&self) -> bool {
            true
        }
    }
    let d = setup();
    let sizes: Vec<u64> = ["a/L.JPG", "a/L.MOV", "a/L.AAE"].iter().map(|f| d.p(f).metadata().unwrap().len()).collect();
    let stop = AtomicBool::new(false);
    let cancelling = |n: u64, _: u64| stop.store(n > 0, Ordering::SeqCst);
    let w = Other(Real { cancel: &stop, sizes: sizes.clone(), progress: &cancelling });
    let plan = d.plan_move("a/L.JPG", "b").unwrap();
    let o = d.ops.run_with(plan.id, false, Some(&w), &trash::put, &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.kept.len()), ("cancelled", 3));
    assert_eq!(std::fs::read_dir(d.p("b")).unwrap().count(), 0);
    let last = Cell::new((0, 0));
    let go = AtomicBool::new(false);
    let show = |n, t| {
        assert!(n >= last.get().0 && n <= t);
        last.set((n, t));
    };
    let w = Other(Real { cancel: &go, sizes, progress: &show });
    let plan = d.plan_move("a/L.JPG", "b").unwrap();
    assert_eq!(d.ops.run_with(plan.id, false, Some(&w), &trash::put, &|_, _| {}).unwrap().trouble, None);
    assert_eq!(last.get().0, last.get().1);
    assert!(d.has("b/L.JPG") && !d.has("a/L.JPG"));
}

#[test]
fn a_listing_follows() {
    let f = |n: &str| FileEntry { name: n.into(), size: Some(1), mtime: Some(1) };
    let mut l = Listing { dirs: vec!["d".into()], files: vec![f("IMG_1.jpg"), f("IMG_2.jpg"), f("IMG_10.jpg")], ..Default::default() };
    let s = Stamp { size: 5, mtime: 6 };
    edit_listing(&mut l, &["IMG_2.jpg".into()], &[("IMG_3.jpg".into(), s), ("IMG_3.AAE".into(), s), ("IMG_1.jpg".into(), s)]);
    assert_eq!(l.files.iter().map(|f| (f.name.as_str(), f.size)).collect::<Vec<_>>(), [("IMG_1.jpg", Some(5)), ("IMG_3.jpg", Some(5)), ("IMG_10.jpg", Some(1))]);
}

/// All files must still be what was asked about before the first one goes: a photo
/// edited meanwhile keeps its video.
#[test]
fn nothing_is_deleted_if_one_of_them_changed() {
    for (file, bin) in [("a/L.JPG", Bin::Maybe), ("a/L.JPG", Bin::No), ("a/L.AAE", Bin::Maybe)] {
        let d = setup();
        let plan = d.ops.plan_delete_with(&d.p("a/L.JPG"), (None, None), |_| bin).unwrap();
        std::fs::write(d.p(file), b"edited").unwrap();
        let o = d.ops.run_with(plan.id, false, None, &|_| panic!("not even tried"), &|_, _| {}).unwrap();
        assert_eq!((o.trouble.unwrap().code, o.removed.len(), o.kept.len()), ("changed", 0, 3));
        assert!(d.has("a/L.JPG") && d.has("a/L.MOV") && d.has("a/L.AAE"));
    }
}

/// The video went to the trash, the photo was refused: said so, and only what is left
/// is asked about next.
#[test]
fn half_in_the_trash_is_told() {
    let d = setup();
    std::fs::remove_file(d.p("a/L.AAE")).unwrap();
    let any = (None, None);
    let plan = d.ops.plan_delete_with(&d.p("a/L.JPG"), any, |_| Bin::Maybe).unwrap();
    let bin = |p: &Path| if p.ends_with("L.MOV") { std::fs::remove_file(p).map_err(|e| Refused::Failed(e.to_string())) } else { Err(Refused::NoBin) };
    let o = d.ops.run_with(plan.id, false, None, &bin, &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.removed.len(), o.kept.len()), ("no-bin", 1, 1));
    let plan = d.ops.plan_delete_with(&d.p("a/L.JPG"), any, |_| Bin::Maybe).unwrap();
    assert!(plan.forever && plan.files.len() == 1);
}

/// "Undo" works inside the folder opened, like everything else; it is not forgotten.
#[test]
fn undo_only_inside_the_folder_opened() {
    let d = setup();
    d.do_move("a/one.jpg", "b");
    d.ops.set_root(&d.base.join("out"));
    assert_eq!(code(d.ops.undo(&|_, _| {})), "outside");
    // Only one of the two folders is in it.
    d.ops.set_root(&d.p("b"));
    assert_eq!(code(d.ops.undo(&|_, _| {})), "outside");
    assert!(d.has("b/one.jpg") && !d.has("a/one.jpg"));
    d.ops.set_root(&d.root);
    assert_eq!(d.ops.undo(&|_, _| {}).unwrap().trouble, None);
    assert!(d.has("a/one.jpg") && !d.has("b/one.jpg"));
}

/// The app is open twice: they share the list of what is half done, so only one of
/// them moves at a time, and neither cleans up what the other is making.
#[test]
fn two_apps_do_not_clean_up_each_others_work() {
    struct Then<'a>(&'a dyn Fn());
    impl Watch for Then<'_> {
        fn at(&self, s: Step) -> io::Result<()> {
            if s == Step::Compare(0, 0) {
                (self.0)();
            }
            Ok(())
        }
        fn other_drive(&self) -> bool {
            true
        }
    }
    let d = setup();
    let plan = d.plan_move("a/one.jpg", "b").unwrap();
    let ran = Cell::new(false);
    let second = || {
        let other = Ops::new(&d.base.join("app"));
        other.set_root(&d.root); // (cleans up)
        let plan = other.plan_move(&d.p("a/L.JPG"), (None, None), &d.p("b")).unwrap();
        assert_eq!(code(other.run(plan.id, false, &|_, _| {})), "busy");
        ran.set(true);
    };
    let o = d.ops.run_with(plan.id, false, Some(&Then(&second)), &trash::put, &|_, _| {}).unwrap();
    assert_eq!((o.trouble, ran.get()), (None, true));
    // Afterwards the other one can.
    let other = Ops::new(&d.base.join("app"));
    other.set_root(&d.root);
    let plan = other.plan_move(&d.p("a/L.JPG"), (None, None), &d.p("b")).unwrap();
    assert_eq!(other.run(plan.id, false, &|_, _| {}).unwrap().trouble, None);
}

/// The trash takes the JPEG and refuses only the RAW file: the JPEG is never planned,
/// or deleted, for good because of that. The RAW file by itself is, if asked.
#[test]
fn the_trash_refusing_the_raw_file_says_nothing_about_the_photo() {
    let any = (None, None);
    let maybe = |_: &Path| Bin::Maybe;
    let put = |p: &Path| if p.extension().unwrap() == "CR3" { Err(Refused::NoBin) } else { std::fs::remove_file(p).map_err(|e| Refused::Failed(e.to_string())) };
    let d = setup();
    std::fs::write(d.p("a/one.CR3"), b"raw").unwrap();
    // The RAW file refused by itself, and kept.
    let plan = d.ops.plan_delete_with(&d.p("a/one.CR3"), any, maybe).unwrap();
    assert_eq!(d.ops.run_with(plan.id, false, None, &put, &|_, _| {}).unwrap().trouble.unwrap().code, "no-bin");
    // The JPEG beside: the trash, as always. The RAW file, ticked again, stays and is named.
    let plan = d.ops.plan_delete_with(&d.p("a/one.jpg"), any, maybe).unwrap();
    assert!(!plan.forever, "the JPEG can go to the trash");
    let o = d.ops.run_with(plan.id, true, None, &put, &|_, _| {}).unwrap();
    let t = o.trouble.unwrap();
    assert_eq!((t.code, &t.names[..]), ("no-bin", &["one.CR3".to_string()][..]));
    assert!(!d.has("a/one.jpg") && d.has("a/one.CR3") && o.removed.len() == 1);
    assert!(d.ops.plan_delete_with(&d.p("a/one.CR3"), any, maybe).unwrap().forever);
}

/// "For good" after the trash refused one file: what the trash does take goes there.
#[test]
fn for_good_only_what_the_trash_refuses() {
    let any = (None, None);
    let maybe = |_: &Path| Bin::Maybe;
    let d = setup();
    std::fs::write(d.p("a/L.CR3"), b"raw").unwrap();
    let put = |p: &Path| if p.ends_with("L.MOV") { Err(Refused::NoBin) } else { std::fs::rename(p, d.p("b").join(name_of(p))).map_err(|e| Refused::Failed(e.to_string())) };
    let plan = d.ops.plan_delete_with(&d.p("a/L.JPG"), any, maybe).unwrap();
    d.ops.run_with(plan.id, false, None, &put, &|_, _| {}).unwrap();
    let plan = d.ops.plan_delete_with(&d.p("a/L.JPG"), any, maybe).unwrap();
    assert!(plan.forever && d.has("a/L.JPG") && d.has("a/L.MOV"));
    let o = d.ops.run_with(plan.id, true, None, &put, &|_, _| {}).unwrap();
    assert_eq!((o.trouble, o.removed.len(), o.trashed.len()), (None, 4, 3));
    assert!(d.has("b/L.JPG") && d.has("b/L.AAE") && d.has("b/L.CR3"), "these could go to the trash");
    assert!(!d.has("b/L.MOV") && !d.has("a/L.MOV"));
}

/// A folder or a link called like a RAW file (or a video, or edits) is not one, and
/// does not keep the photo from being moved.
#[test]
fn a_folder_called_like_a_raw_file() {
    for ext in ["CR3", "MOV", "AAE"] {
        let d = setup();
        std::fs::create_dir(d.p("a").join(format!("one.{ext}"))).unwrap();
        let plan = d.plan_move("a/one.jpg", "b").unwrap_or_else(|t| panic!("{ext}: {t:?}"));
        assert_eq!((plan.files.len(), plan.raws.len(), &plan.left[..]), (1, 0, &[format!("one.{ext}")][..]));
        assert!(d.ops.run(plan.id, true, &|_, _| {}).unwrap().trouble.is_none() && d.has("b/one.jpg"));
    }
}

/// ...and if the trash fails in another way meanwhile, nothing has been deleted for good.
/// Asked about anew later, it is the trash again.
#[test]
fn for_good_stops_if_the_trash_fails_otherwise() {
    let d = setup();
    let p = d.p("a/L.JPG");
    let plan = d.ops.plan_delete_with(&p, (None, None), |_| Bin::Maybe).unwrap();
    d.ops.run_with(plan.id, false, None, &|_| Err(Refused::NoBin), &|_, _| {}).unwrap();
    let plan = d.ops.plan_delete_with(&p, (None, None), |_| Bin::Maybe).unwrap();
    let o = d.ops.run_with(plan.id, false, None, &|_| Err(Refused::Failed("no".into())), &|_, _| {}).unwrap();
    assert_eq!((o.trouble.unwrap().code, o.removed.len(), o.kept.len()), ("io", 0, 3));
    assert!(p.exists() && d.has("a/L.MOV") && d.has("a/L.AAE"));
    d.ops.plan_delete(&p, (None, None), false).unwrap();
    assert!(d.ops.refused.lock().unwrap().is_empty());
}

/// The disk is pulled out in the middle of a move to it, at every step: nothing is moved,
/// and what is said is that it is not there (not, say, that it cannot keep the date).
#[cfg(target_os = "macos")]
#[test]
fn the_disk_goes_away_during_a_move() {
    struct Pull<'a>(Step, &'a dyn Fn());
    impl Watch for Pull<'_> {
        fn at(&self, s: Step) -> io::Result<()> {
            if s == self.0 {
                self.1();
            }
            Ok(())
        }
    }
    let run = |args: &[&std::ffi::OsStr]| assert!(std::process::Command::new("hdiutil").args(args).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap().success(), "{args:?}");
    let d = setup();
    let img = d.base.join("disk.dmg");
    run(&["create".as_ref(), "-size".as_ref(), "8m".as_ref(), "-fs".as_ref(), "HFS+".as_ref(), "-volname".as_ref(), "ppt-pulled".as_ref(), img.as_os_str()]);
    let at = d.p("disk");
    let size = d.p("a/L.JPG").metadata().unwrap().len();
    // (Copy(0, size): the last thing before the date is set.)
    for step in [Step::Copy(0, 0), Step::Copy(0, size), Step::Compare(0, 0), Step::Copy(1, 0), Step::Publish(0), Step::Publish(1)] {
        for sub in ["disk", "disk/sub"] {
            std::fs::create_dir_all(&at).unwrap();
            run(&["attach".as_ref(), "-nobrowse".as_ref(), "-mountpoint".as_ref(), at.as_os_str(), img.as_os_str()]);
            std::fs::create_dir_all(d.p(sub)).unwrap();
            let pull = || {
                run(&["detach".as_ref(), "-force".as_ref(), at.as_os_str()]);
                std::fs::remove_dir(&at).ok(); // (as in /Volumes)
            };
            let plan = d.plan_move("a/L.JPG", sub).unwrap();
            let o = d.ops.run_with(plan.id, false, Some(&Pull(step, &pull)), &trash::put, &|_, _| {}).unwrap();
            assert_eq!((o.kept.len(), o.moved.len()), (3, 0));
            let t = o.trouble.unwrap();
            assert_eq!((t.code, &t.names[..]), ("away", &[sub.rsplit('/').next().unwrap().to_string()][..]), "{step:?}");
            assert!(d.has("a/L.JPG") && d.has("a/L.MOV") && d.has("a/L.AAE"));
        }
    }
}
