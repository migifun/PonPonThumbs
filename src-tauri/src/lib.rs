//! PonPonThumbs backend.
//!
//! The photo folders are only read, except when the user moves or deletes a photo
//! (`ops`, `fsmove`, `trash`: the only code that changes them). Thumbnails and folder
//! listings are cached in the app's own data folder on the local disk.

pub mod cache;
pub mod fsmove;
pub mod heif;
#[cfg(target_os = "macos")]
pub mod imageio;
pub mod listing;
pub mod live;
pub mod ops;
pub mod raw;
pub mod reader;
pub mod scheduler;
pub mod taken;
pub mod thumb;
pub mod trash;
pub mod video;
pub mod views;
#[cfg(target_os = "macos")]
pub mod vt;
#[cfg(windows)]
pub mod wic;
#[cfg(windows)]
pub mod mf;

use cache::{Cache, ThumbState};
use listing::Listing;
use ops::{CopyOutcome, CopyPlanOut, Looked, Ops, Outcome, PlanOut, Trouble};
use scheduler::{Item, Scheduler};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    cache: Arc<Cache>,
    sched: Scheduler,
    /// Pictures for viewing (`view://`), see `views`.
    views: views::Views,
    /// Capture times read one by one (the selected photo), see `views::TakenReads`.
    taken: Arc<views::TakenReads>,
    /// Folders whose missing capture times are being filled in, with their session.
    filling: std::sync::Mutex<std::collections::HashSet<(u64, String)>>,
    /// Moving and deleting photos.
    ops: Ops,
}

#[derive(Serialize, Clone)]
struct FileOut {
    path: String,
    name: String,
    /// null = not known yet (the folder was read by names only)
    size: Option<u64>,
    mtime: Option<i64>,
    /// 0 = not yet, 1 = ready, 2 = failed (for videos: no frame, shown as a video tile)
    state: u8,
    video: bool,
    /// a camera RAW file
    raw: bool,
    /// Videos: duration in ms, once known.
    dur: Option<u64>,
    /// Capture time (see `taken`): null = not known yet, "" = the file records none.
    taken: Option<String>,
}

#[derive(Serialize, Clone)]
struct ListingOut {
    gen: u64,
    path: String,
    dirs: Vec<String>,
    files: Vec<FileOut>,
    /// true = from the local cache (may be outdated); false = just read from the folder
    cached: bool,
    list_ms: u64,
    /// Thumbnail results with a higher `seq` happened after this listing was made.
    seq: u64,
}

#[derive(Serialize, Clone)]
struct OpenOut {
    gen: u64,
    cached: Option<ListingOut>,
}

#[derive(Serialize, Clone)]
struct ThumbsOut {
    gen: u64,
    /// (path, state, seq, size, mtime, dur, taken) — size/mtime as seen when the file
    /// was opened; dur = video duration in ms; taken = capture time (see `taken`)
    items: Vec<(String, u8, u64, Option<u64>, Option<i64>, Option<u64>, Option<String>)>,
    done: usize,
    total: usize,
    elapsed_ms: u64,
}

#[derive(Serialize, Clone)]
struct ErrorOut {
    gen: u64,
    path: String,
    message: String,
}

#[derive(Serialize, Clone)]
struct SubdirsOut {
    path: String,
    dirs: Vec<String>,
}

fn state_code(s: ThumbState) -> u8 {
    match s {
        ThumbState::Missing => 0,
        ThumbState::Ready => 1,
        ThumbState::Failed => 2,
    }
}

fn join(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).to_string_lossy().into_owned()
}

/// Combines a listing with what the cache already has, and hands the work to the scheduler.
fn prepare(st: &AppState, gen: u64, dir: &str, l: &Listing, cached: bool, list_ms: u64) -> ListingOut {
    let (mut files, items) = files_out(st, dir, l);
    // What the scheduler already knows wins: e.g. a photo that could not be read this
    // time has no cache row but is finished (shown as failed, not as loading).
    let seq = match st.sched.set_items(gen, items) {
        Some((seq, states)) => {
            for (f, s) in files.iter_mut().zip(states) {
                f.state = state_code(s);
            }
            seq
        }
        None => 0,
    };
    ListingOut { gen, path: dir.to_string(), dirs: l.dirs.clone(), files, cached, list_ms, seq }
}

/// The files of a listing with what the cache knows of them (thumbnail state, size
/// and time stored with it, duration, capture time). Cache only.
fn files_out(st: &AppState, dir: &str, l: &Listing) -> (Vec<FileOut>, Vec<Item>) {
    let known = st.cache.states_for_dir(dir);
    let mut extras = st.cache.extras_for_dir(dir);
    let mut files = Vec::with_capacity(l.files.len());
    let mut items = Vec::with_capacity(l.files.len());
    for f in &l.files {
        let path = join(dir, &f.name);
        let kind = listing::image_kind(&f.name).unwrap_or(listing::Kind::Other);
        let row = known.get(&path);
        let state = match thumb::skip_reason(kind, f.size) {
            // e.g. HEIC on Windows, or a huge PNG: shown as "no thumbnail" without reading it.
            Some(_) => ThumbState::Failed,
            None => cache::state_of(row, f.size, f.mtime),
        };
        // Size/time not listed yet: take the ones stored with the cached thumbnail
        // (the background check corrects them if the file has changed since).
        let (size, mtime) = match (f.size, f.mtime, row) {
            (None, None, Some(&(s, m, _))) if state != ThumbState::Missing => (Some(s), Some(m)),
            _ => (f.size, f.mtime),
        };
        items.push(Item { path: path.clone(), size, mtime, kind, state });
        let video = kind == listing::Kind::Video;
        // Stored with the thumbnail: only valid for the same version of the file.
        let (dur, taken) = match extras.remove(&path) {
            Some((d, t)) if state != ThumbState::Missing => (d.filter(|_| video), t),
            _ => (None, None),
        };
        files.push(FileOut { path, name: f.name.clone(), size, mtime, state: state_code(state), video, raw: kind == listing::Kind::Raw, dur, taken });
    }
    (files, items)
}

#[derive(Serialize)]
struct PeekOut {
    path: String,
    dirs: Vec<String>,
    files: Vec<FileOut>,
    /// true: the folder itself was listed (not in the cache)
    read: bool,
}

/// A folder shown next to the current one in the photo list (the folders before
/// and after it). Its contents as last seen, from the cache. Not in the cache:
/// `read` lists its names (one round trip on the drive, nothing else), else None.
/// That listing is not stored (unless there was one of an older version): when the folder becomes the current one it counts
/// as a first visit (no size check after its thumbnails, see `open_folder`).
/// Thumbnails are made for its photos only while they are on screen (`set_shown`);
/// the whole folder only once it is the current one.
#[tauri::command]
async fn peek_folder(app: AppHandle, path: String, read: bool) -> Result<Option<PeekOut>, String> {
    // (On a thread of its own only if the drive is needed.)
    if let Some(out) = peek(&app.state::<AppState>(), &path, false)? {
        return Ok(Some(out));
    }
    if !read {
        return Ok(None);
    }
    on_own_thread(move || peek(&app.state::<AppState>(), &path, true)).await?
}

fn peek(st: &AppState, path: &str, read: bool) -> Result<Option<PeekOut>, String> {
    // Listed by an older version: files shown now are missing in it. It counts as not in
    // the cache, unless the drive is away.
    let (known, old) = match st.cache.get_listing(path) {
        Some(l) if !l.complete() => (None, Some(l)),
        l => (l, None),
    };
    let (l, was_read) = match known {
        Some(l) => (l, false),
        None if read => {
            let then = st.ops.changes();
            let l = match (listing::list_names_cancellable(Path::new(path), &AtomicBool::new(false)), old) {
                (Ok(l), None) => l,
                (Ok(l), old) => {
                    let l = l.with_known_from(old.as_ref());
                    st.ops.still(then, || st.cache.put_listing(path, &l));
                    l
                }
                (Err(_), Some(old)) => old,
                (Err(e), None) => return Err(e.to_string()),
            };
            eprintln!("[pv] listed {} for the photo list ({} dirs, {} images)", path, l.dirs.len(), l.files.len());
            (l, true)
        }
        None => return Ok(None),
    };
    let (files, _) = files_out(st, path, &l);
    Ok(Some(PeekOut { path: path.to_string(), dirs: l.dirs.clone(), files, read: was_read }))
}

/// After the background size check (`full`, same names as `shown`): did any file
/// change? Compared with the size/time we showed, or, where that was unknown, the
/// one stored with the cached thumbnail.
fn files_changed(dir: &str, shown: &Listing, full: &Listing, rows: &HashMap<String, (u64, i64, bool)>) -> bool {
    shown.files.iter().zip(&full.files).any(|(a, b)| {
        let known = match (a.size, a.mtime) {
            (Some(s), Some(m)) => Some((s, m)),
            _ => rows.get(&join(dir, &a.name)).map(|&(s, m, _)| (s, m)),
        };
        known.is_some_and(|k| Some(k) != b.size.zip(b.mtime))
    })
}

/// Opens a folder. Returns at once with the previously cached listing (if any);
/// the fresh listing from the drive arrives later as a `listing` event.
#[tauri::command]
async fn open_folder(app: AppHandle, path: String) -> Result<OpenOut, String> {
    let st = app.state::<AppState>();
    // Nothing here touches the drive, so a cached folder shows even if the drive is offline.
    let gen = st.sched.begin(&path);
    // Pictures of the folder being left are not wanted any more.
    st.views.cancel(None);
    st.taken.cancel();

    let prev = st.cache.get_listing(&path);
    let cached = prev.as_ref().map(|l| prepare(&st, gen, &path, l, true, 0));

    let app2 = app.clone();
    let path2 = path.clone();
    std::thread::spawn(move || {
        let st = app2.state::<AppState>();
        let t = std::time::Instant::now();
        st.sched.set_network(gen, listing::is_network_path(Path::new(&path2)));
        let Some(cancel) = st.sched.cancel_flag(gen) else { return }; // already moved on
        // 1. Names only: one quick round trip, so the tiles appear at once. Sizes and
        //    times are learned by the thumbnail workers when they open each file.
        //    (Again if a photo was moved or deleted meanwhile: it may list it still.)
        let mut then = st.ops.changes();
        let mut read = listing::list_names_cancellable(Path::new(&path2), &cancel);
        while read.is_ok() && st.ops.changes() != then {
            then = st.ops.changes();
            read = listing::list_names_cancellable(Path::new(&path2), &cancel);
        }
        let names = match read {
            Ok(l) => l.with_known_from(prev.as_ref()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return, // user moved on
            Err(e) => {
                let _ = app2.emit("listing-error", ErrorOut { gen, path: path2, message: e.to_string() });
                return;
            }
        };
        let list_ms = t.elapsed().as_millis() as u64;
        eprintln!("[pv] listed {} ({} dirs, {} images) in {list_ms} ms", path2, names.dirs.len(), names.files.len());
        let current = names;
        if prev.as_ref().is_some_and(|p| p.same_names(&current)) {
            // Same names as last time: just confirm.
            if prev.as_ref().is_some_and(|p| !p.complete()) {
                st.ops.still(then, || st.cache.put_listing(&path2, &current));
            }
            let _ = app2.emit("listing-confirmed", serde_json::json!({ "gen": gen, "list_ms": list_ms }));
        } else {
            // (Changed just now: the UI has got the new list from that already.)
            st.ops.still(then, || {
                st.cache.put_listing(&path2, &current);
                let out = prepare(&st, gen, &path2, &current, false, list_ms);
                let _ = app2.emit("listing", out);
            });
        }

        // 2. Files can change without their names changing. Checking sizes/times is
        //    slow on some servers (one disk lookup per file), so it waits until the
        //    thumbnails are done and gives way as soon as the user opens another folder.
        //    Not needed the first time: everything is read then anyway.
        if prev.is_none() || !st.sched.wait_idle(gen) {
            return;
        }
        let t = std::time::Instant::now();
        let then = st.ops.changes();
        let Ok(full) = listing::list_sizes_cancellable(Path::new(&path2), &cancel) else { return };
        eprintln!("[pv] checked sizes in {} in {} ms", path2, t.elapsed().as_millis());
        st.ops.still(then, || {
            if !full.same_names(&current) {
                // Changed again meanwhile; the next visit sorts it out.
                st.cache.put_listing(&path2, &full);
                return;
            }
            let changed = files_changed(&path2, &current, &full, &st.cache.states_for_dir(&path2));
            if full != current {
                st.cache.put_listing(&path2, &full);
            }
            if changed {
                let out = prepare(&st, gen, &path2, &full, false, list_ms);
                let _ = app2.emit("listing", out);
            }
        });
    });
    Ok(OpenOut { gen, cached })
}

#[derive(Deserialize)]
struct ShownPart {
    dir: String,
    /// file names in that folder, top first
    names: Vec<String>,
}

/// The photos of `parts` to make: names only (nothing outside their folder), and
/// not those the cache already has a result for. Those are returned with their
/// state (1 ready, 2 failed), for the UI to show.
fn shown_items(cache: &Cache, parts: Vec<ShownPart>) -> (Vec<(String, Item)>, Vec<(String, u8)>) {
    let mut items = Vec::new();
    let mut known = Vec::new();
    for p in parts {
        let rows = cache.states_for_dir(&p.dir);
        for n in p.names {
            if n.is_empty() || n == "." || n == ".." || n.contains('/') || n.contains('\\') {
                continue;
            }
            let Some(kind) = listing::image_kind(&n) else { continue };
            let path = join(&p.dir, &n);
            match cache::state_of(rows.get(&path), None, None) {
                ThumbState::Missing => items.push((p.dir.clone(), Item { path, size: None, mtime: None, kind, state: ThumbState::Missing })),
                s => known.push((path, state_code(s))),
            }
        }
    }
    (items, known)
}

/// Photos and videos of other folders of the photo list that are on screen and
/// have no thumbnail yet: made along with the visible photos of the current
/// folder (see `Scheduler::set_extra`). Each call replaces the last one. Returns
/// those the cache already has (made since the UI last heard of them).
#[tauri::command]
fn set_shown(state: State<'_, AppState>, gen: u64, parts: Vec<ShownPart>) -> Vec<(String, u8)> {
    let (items, known) = shown_items(&state.cache, parts);
    state.sched.set_extra(gen, items);
    known
}

/// Are RAW files shown? Hidden, no thumbnails are made for them, and they do not count.
/// (Which files the list shows is decided in the UI.)
#[tauri::command]
fn set_raw(state: State<'_, AppState>, show: bool) {
    state.sched.set_raw(show);
}

#[tauri::command]
fn set_visible(state: State<'_, AppState>, gen: u64, first: usize, last: usize) {
    state.sched.set_visible(gen, first, last);
}

/// Subfolders for the tree. Cached answer first; a refresh in the background
/// sends a `subdirs` event if anything changed.
#[tauri::command]
async fn list_subdirs(app: AppHandle, path: String) -> Result<Vec<String>, String> {
    let st = app.state::<AppState>();
    if let Some(l) = st.cache.get_listing(&path) {
        let app2 = app.clone();
        let p = path.clone();
        let dirs = l.dirs.clone();
        std::thread::spawn(move || {
            // Names only (fast); sizes we already know are kept.
            let st = app2.state::<AppState>();
            let then = st.ops.changes();
            if let Ok(fresh) = listing::list_names_cancellable(Path::new(&p), &AtomicBool::new(false)) {
                if !fresh.same_names(&l) || !l.complete() {
                    let fresh = fresh.with_known_from(Some(&l));
                    st.ops.still(then, || st.cache.put_listing(&p, &fresh));
                    if fresh.dirs != l.dirs {
                        let _ = app2.emit("subdirs", SubdirsOut { path: p, dirs: fresh.dirs });
                    }
                }
            }
        });
        return Ok(dirs);
    }
    let p = PathBuf::from(&path);
    let l = on_own_thread(move || listing::list_names_cancellable(&p, &AtomicBool::new(false)))
        .await?
        .map_err(|e| e.to_string())?;
    st.cache.put_listing(&path, &l);
    Ok(l.dirs)
}

/// Cache status (`none` / `partial` / `full` / `empty`) of each folder, from the
/// cache only: no access to the drive.
#[tauri::command]
async fn folder_status(app: AppHandle, paths: Vec<String>) -> Vec<cache::FolderStatus> {
    let st = app.state::<AppState>();
    let raw = st.sched.raw();
    paths.iter().map(|p| st.cache.folder_status(p, raw)).collect()
}

/// Folder given on the command line (e.g. `PonPonThumbs /Volumes/photos/album`), if any.
#[tauri::command]
async fn initial_folder() -> Option<String> {
    on_own_thread(|| std::env::args().skip(1).find(|a| !a.starts_with('-') && Path::new(a).is_dir())).await.ok().flatten()
}

/// Runs `f` on a thread of its own and waits for it without taking a thread of the
/// async runtime (which runs every command) or of its shared blocking pool. For
/// calls that touch a drive or hand something to the OS: one that never returns
/// (a drive gone away) then holds only its own thread, and every other command
/// still runs. Sync commands would run on the main thread and freeze the window.
async fn on_own_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.try_send(f());
        })
        .map_err(|e| e.to_string())?;
    rx.recv().await.ok_or_else(|| "failed".to_string())
}

/// Development aid: `--selftest` makes the UI scroll around and report what it shows.
#[tauri::command]
fn selftest_enabled() -> bool {
    std::env::args().any(|a| a == "--selftest")
}

#[tauri::command]
fn ui_log(msg: String) {
    eprintln!("[ui] {msg}");
}

#[tauri::command]
async fn open_file(path: String) -> Result<(), String> {
    // Hands the file to the OS default app (Preview / Photos).
    on_own_thread(move || open::that_detached(&path).map_err(|e| e.to_string())).await?
}

#[derive(Serialize)]
struct HeicSupportOut {
    /// "ok", or on Windows "missing_heif" / "missing_hevc" (which Microsoft extension
    /// to install) / "failed" (anything else: `detail` says what); "unsupported" on
    /// other systems.
    status: &'static str,
    detail: String,
    /// Error code of the failed check, e.g. "0x88982F8B" (empty if none).
    code: String,
}

/// Can this computer make HEIC thumbnails? Waits for the check (a few seconds at most).
#[tauri::command]
async fn heic_support() -> HeicSupportOut {
    #[cfg(target_os = "macos")]
    return HeicSupportOut { status: "ok", detail: String::new(), code: String::new() };
    #[cfg(windows)]
    return tauri::async_runtime::spawn_blocking(|| {
        let (s, detail, code) = wic::support_for_ui();
        let status = match s {
            wic::HeicSupport::Ok => "ok",
            wic::HeicSupport::MissingHeif => "missing_heif",
            wic::HeicSupport::MissingHevc => "missing_hevc",
            wic::HeicSupport::MaybeMissing => "maybe_missing",
            wic::HeicSupport::MaybeHevc => "maybe_hevc",
            wic::HeicSupport::Failed => "failed",
        };
        HeicSupportOut { status, detail, code: code.map(|c| format!("0x{c:08X}")).unwrap_or_default() }
    })
    .await
    .unwrap_or(HeicSupportOut { status: "failed", detail: "check crashed".into(), code: String::new() });
    #[allow(unreachable_code)]
    HeicSupportOut { status: "unsupported", detail: String::new(), code: String::new() }
}

/// Microsoft Store pages of the extensions HEIC needs on Windows.
fn store_url(product: &str) -> Option<&'static str> {
    match product {
        "heif" => Some("ms-windows-store://pdp/?ProductId=9PMMSR1CGPWG"),
        "hevc" => Some("ms-windows-store://pdp/?ProductId=9NMZLZ57R3T7"),
        _ => None,
    }
}

/// Opens the Store page of one of the extensions (only those two pages).
#[tauri::command]
async fn open_store(product: String) -> Result<(), String> {
    let url = store_url(&product).ok_or("unknown product")?;
    on_own_thread(move || open::that_detached(url).map_err(|e| e.to_string())).await?
}

#[derive(Serialize)]
struct CacheInfo {
    bytes: i64,
    limit: i64,
    location: String,
}

#[tauri::command]
fn cache_info(app: AppHandle, state: State<'_, AppState>) -> CacheInfo {
    CacheInfo {
        bytes: state.cache.total_bytes(),
        limit: state.cache.limit(),
        location: cache_dir(&app).to_string_lossy().into_owned(),
    }
}

#[tauri::command]
async fn clear_cache(app: AppHandle) {
    let cache = app.state::<AppState>().cache.clone();
    let _ = on_own_thread(move || cache.clear()).await;
}

fn cache_dir(app: &AppHandle) -> PathBuf {
    app.path().app_cache_dir().unwrap_or_else(|_| std::env::temp_dir().join("ponponthumbs"))
}


fn view_response(state: &AppState, uri: &str) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::Response;
    // view://localhost/<percent-encoded path>?max=<px>&ch=<p|v|n>&g=<session>&v=<size-mtime>
    let after_scheme = uri.split_once("://").map(|x| x.1).unwrap_or(uri);
    let rest = after_scheme.split_once('/').map(|x| x.1).unwrap_or("");
    let (path_part, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = percent_encoding::percent_decode_str(path_part).decode_utf8_lossy().into_owned();
    let arg = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='));
    let max = arg("max").and_then(|m| m.parse().ok()).unwrap_or(1024u32);
    let ch = arg("ch").unwrap_or("p");
    let gen = arg("g").and_then(|g| g.parse().ok()).unwrap_or(0u64);
    let fail = |status: u16, msg: String| {
        Response::builder()
            .status(status)
            .header("Content-Type", "text/plain")
            .header("Access-Control-Allow-Origin", "*")
            .body(msg.into_bytes())
            .unwrap()
    };
    let t = std::time::Instant::now();
    match state.views.make(&state.sched, gen, ch, &path, max) {
        Ok(pic) => {
            eprintln!("[pv] view {}x{} ({} KB read) in {} ms", pic.w, pic.h, pic.bytes_read / 1024, t.elapsed().as_millis());
            Response::builder()
                .status(200)
                .header("Content-Type", "image/jpeg")
                // The URL names the file version (size and time), so a repeat is the same picture.
                .header("Cache-Control", "max-age=3600")
                .header("Access-Control-Allow-Origin", "*")
                .body(pic.jpeg)
                .unwrap()
        }
        Err(views::ViewError::Gone) => fail(409, "no longer wanted".into()),
        Err(views::ViewError::Refused(m)) => fail(404, m),
        Err(views::ViewError::Failed(m)) => fail(415, m),
    }
}

/// The picture of a channel ("p" preview, "v" large view, "n" read ahead; none = all) is no
/// longer wanted: its read stops, and thumbnails no longer wait for it.
#[tauri::command]
fn cancel_view(app: AppHandle, ch: Option<String>) {
    let st = app.state::<AppState>();
    st.views.cancel(ch.as_deref());
    st.sched.wake();
}

/// Capture time of one file, read now (the selected photo, when its thumbnail was
/// made before times were kept). See `views::TakenReads`: off the async runtime,
/// latest request only.
#[tauri::command]
async fn read_taken(app: AppHandle, path: String) -> Result<String, String> {
    let st = app.state::<AppState>();
    views::TakenReads::read(st.taken.clone(), st.cache.clone(), path).await
}

/// Looks up the capture times of files whose thumbnails were made before they were
/// kept, once the current folder's thumbnails are done. `path`: the current folder or
/// another one on screen. Reads only the bytes holding the time; stops when the user
/// opens another folder. Results go out as `dates`.
#[tauri::command]
fn fill_dates(app: AppHandle, gen: u64, path: String) {
    let st = app.state::<AppState>();
    if !st.filling.lock().unwrap().insert((gen, path.clone())) {
        return; // already running for this folder
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        let st = app2.state::<AppState>();
        let done = || {
            st.filling.lock().unwrap().remove(&(gen, path.clone()));
        };
        if !st.sched.wait_idle(gen) {
            return done();
        }
        let Some(cancel) = st.sched.cancel_flag(gen) else { return done() };
        let t = std::time::Instant::now();
        // (out of the way of a picture the user is waiting for)
        let (total, bytes) = read_missing_dates(&st.cache, &path, &cancel, || st.sched.hold_wait(), |items, all| {
            let mut out = serde_json::json!({ "gen": gen, "path": path, "items": items });
            if all {
                out["done"] = true.into();
            }
            let _ = app2.emit("dates", out);
        });
        eprintln!("[pv] filled {total} capture times in {} ms, {} KB read", t.elapsed().as_millis(), bytes / 1024);
        done();
    });
}

// ---------------------------------------------------------------- moving, deleting

/// The folder at the top of the folder list: photos are moved and deleted only
/// inside it.
#[tauri::command]
async fn set_root(app: AppHandle, path: String) -> Result<(), String> {
    on_own_thread(move || app.state::<AppState>().ops.set_root(Path::new(&path))).await
}

/// A photo as the list shows it.
#[derive(Deserialize)]
struct Seen {
    path: String,
    size: Option<u64>,
    mtime: Option<i64>,
}

fn crashed(e: String) -> Trouble {
    Trouble { code: "io", names: vec![], detail: e }
}

/// What moving `photo` to the folder `dest` would do. Changes nothing.
#[tauri::command]
async fn plan_move(app: AppHandle, photo: Seen, dest: String) -> Result<PlanOut, Trouble> {
    on_own_thread(move || app.state::<AppState>().ops.plan_move(Path::new(&photo.path), (photo.size, photo.mtime), Path::new(&dest))).await.map_err(crashed)?
}

/// What deleting `photo` would do. Changes nothing.
#[tauri::command]
async fn plan_delete(app: AppHandle, photo: Seen, again: bool) -> Result<PlanOut, Trouble> {
    on_own_thread(move || app.state::<AppState>().ops.plan_delete(Path::new(&photo.path), (photo.size, photo.mtime), again)).await.map_err(crashed)?
}

#[derive(Serialize)]
struct Done {
    #[serde(flatten)]
    outcome: Outcome,
    /// The folders it touched, as they are now (those the cache knows).
    folders: Vec<ListingOut>,
    /// All folders it touched.
    touched: Vec<String>,
}

/// Does what was planned and shown to the user (see `ops`). `raws`: with the RAW files of
/// the same name, as the user chose.
#[tauri::command]
async fn run_plan(app: AppHandle, id: u64, raws: bool) -> Result<Done, Trouble> {
    on_own_thread(move || finish(&app, |p| app.state::<AppState>().ops.run(id, raws, p))).await.map_err(crashed)?
}

#[tauri::command]
async fn undo_move(app: AppHandle) -> Result<Done, Trouble> {
    on_own_thread(move || finish(&app, |p| app.state::<AppState>().ops.undo(p))).await.map_err(crashed)?
}

/// A photo picked for the album (see `ops::album`): what belongs to it, and its size.
#[tauri::command]
async fn album_look(app: AppHandle, path: String) -> Result<Looked, Trouble> {
    on_own_thread(move || app.state::<AppState>().ops.look(Path::new(&path))).await.map_err(crashed)?
}

/// What copying photos of the album (numbers from `album_look`) to `dest` would do.
#[tauri::command]
async fn plan_copy(app: AppHandle, ids: Vec<u64>, dest: String) -> Result<CopyPlanOut, Trouble> {
    on_own_thread(move || app.state::<AppState>().ops.plan_copy(&ids, Path::new(&dest))).await.map_err(crashed)?
}

/// Copies them. The originals are only read.
#[tauri::command]
async fn run_copy(app: AppHandle, id: u64, raws: bool) -> Result<CopyOutcome, Trouble> {
    on_own_thread(move || {
        let last = std::cell::Cell::new(None::<std::time::Instant>);
        app.state::<AppState>().ops.run_copy(id, raws, &|done, total, n, of| {
            if last.get().is_none_or(|t| t.elapsed().as_millis() >= 100) {
                last.set(Some(std::time::Instant::now()));
                let _ = app.emit("copy-progress", serde_json::json!({ "done": done, "total": total, "n": n, "of": of }));
            }
        })
    })
    .await
    .map_err(crashed)?
}

/// Stops a copy (the album's; or one to another drive: nothing is moved then).
#[tauri::command]
fn cancel_op(state: State<'_, AppState>) {
    state.ops.cancel();
}

fn finish(app: &AppHandle, op: impl FnOnce(&dyn Fn(u64, u64)) -> Result<Outcome, Trouble>) -> Result<Done, Trouble> {
    let last = std::cell::Cell::new(std::time::Instant::now());
    let outcome = op(&|done, total| {
        if last.get().elapsed().as_millis() >= 150 {
            last.set(std::time::Instant::now());
            let _ = app.emit("op-progress", serde_json::json!({ "done": done, "total": total }));
        }
    })?;
    let st = app.state::<AppState>();
    let (folders, touched) = after(&st, &outcome);
    Ok(Done { outcome, folders, touched })
}

fn split(path: &str) -> (String, String) {
    let p = Path::new(path);
    (p.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned(), p.file_name().unwrap_or_default().to_string_lossy().into_owned())
}

/// Cache and lists follow what was done, without reading the folders again.
fn after(st: &AppState, o: &Outcome) -> (Vec<ListingOut>, Vec<String>) {
    st.ops.changed(|| {
        // folder -> (names gone, names new)
        let mut dirs: std::collections::BTreeMap<String, (Vec<String>, Vec<(String, fsmove::Stamp)>)> = Default::default();
        for ((from, to), (was, now)) in o.moved.iter().zip(&o.stamps) {
            let ((a, n), (b, m)) = (split(from), split(to));
            st.cache.move_file(from, to, &b, (was.size, was.mtime), (now.size, now.mtime));
            dirs.entry(a).or_default().0.push(n);
            dirs.entry(b).or_default().1.push((m, *now));
        }
        for (_, to) in &o.both {
            let (b, m) = split(to);
            if let Ok(s) = fsmove::stamp(Path::new(to)) {
                dirs.entry(b).or_default().1.push((m, s));
            }
        }
        for p in &o.removed {
            let (a, n) = split(p);
            st.cache.remove_file(p);
            dirs.entry(a).or_default().0.push(n);
        }
        let mut out = Vec::new();
        for (dir, (gone, new)) in &dirs {
            let Some(mut l) = st.cache.get_listing(dir) else { continue };
            ops::edit_listing(&mut l, gone, new);
            st.cache.put_listing(dir, &l);
            out.push(folder_now(st, dir, &l));
        }
        (out, dirs.into_keys().collect())
    })
}

/// A folder's contents for the UI; the current one's also for the scheduler.
fn folder_now(st: &AppState, dir: &str, l: &Listing) -> ListingOut {
    let (gen, cur) = st.sched.current();
    if cur == dir {
        return prepare(st, gen, dir, l, false, 0);
    }
    let (files, _) = files_out(st, dir, l);
    ListingOut { gen: 0, path: dir.to_string(), dirs: l.dirs.clone(), files, cached: false, list_ms: 0, seq: 0 }
}

/// The list was out of date (a photo gone or changed): the folder's names are read
/// again, and size and time of `photo`.
#[tauri::command]
async fn refresh_folder(app: AppHandle, path: String, photo: Option<String>) -> Result<ListingOut, String> {
    on_own_thread(move || {
        let st = app.state::<AppState>();
        for _ in 0..5 {
            let then = st.ops.changes();
            let prev = st.cache.get_listing(&path);
            let mut l = listing::list_names_cancellable(Path::new(&path), &AtomicBool::new(false)).map_err(|e| e.to_string())?.with_known_from(prev.as_ref());
            if let Some(p) = &photo {
                let name = split(p).1;
                if let (Some(f), Ok(s)) = (l.files.iter_mut().find(|f| f.name == name), fsmove::stamp(Path::new(p))) {
                    (f.size, f.mtime) = (Some(s.size), Some(s.mtime));
                }
            }
            if let Some(out) = st.ops.still(then, || {
                st.cache.put_listing(&path, &l);
                folder_now(&st, &path, &l)
            }) {
                return Ok(out);
            }
        }
        Err("changing all the time".to_string())
    })
    .await?
}

/// Reads and stores the capture times missing from the cache for the files of `dir`.
/// `wait` comes before each file. `tell(times, all)`: a few at a time; `all` once the
/// whole folder was gone through, with every time known of it (the UI may have missed
/// some: read for the preview, or by a lookup stopped when the user moved on). Stopped
/// by `cancel`, `all` is never told: what was not read yet is not "without a date".
/// (files to read, bytes read)
fn read_missing_dates(cache: &Cache, dir: &str, cancel: &Arc<AtomicBool>, wait: impl Fn(), tell: impl Fn(Vec<(String, String)>, bool)) -> (usize, u64) {
    let stopped = || cancel.load(std::sync::atomic::Ordering::Relaxed);
    let rows = cache.taken_missing(dir);
    let (total, mut bytes, mut found) = (rows.len(), 0u64, Vec::new());
    let mut last = std::time::Instant::now();
    for (file, size, mtime) in rows {
        if stopped() {
            break;
        }
        wait();
        let kind = listing::image_kind(&file).unwrap_or(listing::Kind::Other);
        let Ok(mut src) = reader::Source::open(Path::new(&file), cancel.clone()) else { continue };
        // Only for the version of the file the row was made from.
        if src.size != size || src.mtime != mtime {
            continue;
        }
        let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thumb::taken_only(&mut src, kind)));
        bytes += src.bytes_read;
        match taken {
            Ok(Ok(t)) => found.push((file, size, mtime, t)),
            Ok(Err(_)) => continue, // I/O trouble: try again another time
            Err(_) => found.push((file, size, mtime, String::new())),
        }
        if found.len() >= 64 || last.elapsed().as_millis() > 300 {
            cache.set_taken(&found);
            tell(found.drain(..).map(|(p, _, _, t)| (p, t)).collect(), false);
            last = std::time::Instant::now();
        }
    }
    cache.set_taken(&found);
    // (Also stopped in the middle of the last file.)
    if !stopped() {
        tell(cache.taken_known(dir), true);
    }
    (total, bytes)
}

fn thumb_response(state: &AppState, uri: &str) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::Response;
    // thumb://localhost/<percent-encoded path>?v=...
    let after_scheme = uri.split_once("://").map(|x| x.1).unwrap_or(uri);
    let path_part = after_scheme.split_once('/').map(|x| x.1).unwrap_or("");
    let path_part = path_part.split('?').next().unwrap_or("");
    let path = percent_encoding::percent_decode_str(path_part).decode_utf8_lossy().into_owned();
    match state.cache.get_thumb(&path) {
        Some(data) => Response::builder()
            .status(200)
            .header("Content-Type", "image/jpeg")
            .header("Cache-Control", "max-age=31536000, immutable")
            .header("Access-Control-Allow-Origin", "*")
            .body(data)
            .unwrap(),
        None => Response::builder().status(404).body(Vec::new()).unwrap(),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol("thumb", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let uri = request.uri().to_string();
            tauri::async_runtime::spawn_blocking(move || {
                let st = app.state::<AppState>();
                responder.respond(thumb_response(&st, &uri));
            });
        })
        .register_asynchronous_uri_scheme_protocol("view", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let uri = request.uri().to_string();
            tauri::async_runtime::spawn_blocking(move || {
                let st = app.state::<AppState>();
                responder.respond(view_response(&st, &uri));
            });
        })
        .setup(|app| {
            // Find out once, in the background, whether HEIC can be decoded here, so
            // the first folder rarely has to wait for it.
            #[cfg(windows)]
            wic::start();
            let dir = cache_dir(app.handle());
            let cache = Arc::new(Cache::open(&dir)?);
            let handle = app.handle().clone();
            let sched = Scheduler::new(cache.clone(), move |u| {
                let out = ThumbsOut {
                    gen: u.gen,
                    items: u.items.into_iter().map(|t| (t.path, state_code(t.state), t.seq, t.size, t.mtime, t.dur, t.taken)).collect(),
                    done: u.done,
                    total: u.total,
                    elapsed_ms: u.elapsed_ms,
                };
                let _ = handle.emit("thumbs", out);
            });
            // HEIC jobs wait for the check: start them as soon as it is done.
            #[cfg(windows)]
            wic::on_settled({
                let sched = sched.clone();
                move || sched.wake()
            });
            let own = app.path().app_data_dir().unwrap_or_else(|_| dir.clone());
            app.manage(AppState { cache, sched, views: Default::default(), taken: Default::default(), filling: Default::default(), ops: Ops::new(&own) });
            Ok(())
        })
        // Closed while photos are being moved: once each time, the UI says so instead (what is
        // half done is safe either way, see `fsmove::Journal`).
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                if w.state::<AppState>().ops.hold_closing() {
                    api.prevent_close();
                    let _ = w.emit("op-closing", ());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_folder,
            peek_folder,
            initial_folder,
            selftest_enabled,
            ui_log,
            set_visible,
            set_raw,
            set_shown,
            list_subdirs,
            folder_status,
            open_file,
            fill_dates,
            cancel_view,
            read_taken,
            heic_support,
            open_store,
            cache_info,
            clear_cache,
            set_root,
            plan_move,
            plan_delete,
            run_plan,
            undo_move,
            cancel_op,
            album_look,
            plan_copy,
            run_copy,
            refresh_folder
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Folders seen by version 0.5.0: their listings in the cache lack the RAW files.
    #[test]
    fn listings_of_an_older_version_are_read_again() {
        let d = std::env::temp_dir().join(format!("pv-lib-old-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        let (raws, both, away) = (d.join("raws"), d.join("both"), d.join("away"));
        for p in [&raws, &both] {
            std::fs::create_dir_all(p).unwrap();
            for n in ["1.CR3", "2.CR3"] {
                std::fs::write(p.join(n), b"raw").unwrap();
            }
        }
        std::fs::write(both.join("1.JPG"), b"jpeg").unwrap();
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache.clone(), |_| {});
        let st = AppState { cache, sched, views: Default::default(), taken: Default::default(), filling: Default::default(), ops: Ops::new(&d.join("app")) };
        let s = |p: &Path| p.to_string_lossy().into_owned();
        st.cache.put_json(&s(&raws), r#"{"dirs":[],"files":[]}"#);
        st.cache.put_json(&s(&both), r#"{"dirs":[],"files":[{"name":"1.JPG","size":4,"mtime":5}]}"#);
        st.cache.put_json(&s(&away), r#"{"dirs":[],"files":[{"name":"9.JPG","size":4,"mtime":5}]}"#);
        // Not "no photos here", without a look at the drive.
        assert!(peek(&st, &s(&raws), false).unwrap().is_none());
        assert_ne!(st.cache.folder_status(&s(&raws), true), cache::FolderStatus::Empty);
        let names = |p: &Path| peek(&st, &s(p), true).unwrap().unwrap().files.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&raws), ["1.CR3", "2.CR3"]);
        assert_eq!(names(&both), ["1.CR3", "1.JPG", "2.CR3"]);
        // Read once only, with what was known already.
        let l = peek(&st, &s(&both), false).unwrap().expect("kept in the cache");
        assert!(!l.read && l.files[1].size == Some(4));
        // The drive is away: what was seen last, as before.
        assert_eq!(names(&away), ["9.JPG"]);
        // A file moved into such a folder does not make its listing a new one.
        st.cache.put_json(&s(&both), r#"{"dirs":[],"files":[]}"#);
        let to = s(&both.join("1.JPG"));
        after(&st, &Outcome { moved: vec![(s(&raws.join("x.JPG")), to)], stamps: vec![(fsmove::stamp(&both.join("1.JPG")).unwrap(), fsmove::stamp(&both.join("1.JPG")).unwrap())], ..Default::default() });
        assert_eq!(names(&both).len(), 3);
        std::fs::remove_dir_all(&d).ok();
    }

    /// After a move the lists and the cache are right without reading a folder again.
    #[test]
    fn lists_follow_a_move_and_a_deletion() {
        let d = std::env::temp_dir().join(format!("pv-lib-after-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for n in ["1.jpg", "2.jpg", "3.jpg"] {
            image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(a.join(n)).unwrap();
        }
        let cache = Arc::new(Cache::open(&d.join("cache")).unwrap());
        let sched = Scheduler::new(cache.clone(), |_| {});
        let st = AppState { cache, sched, views: Default::default(), taken: Default::default(), filling: Default::default(), ops: Ops::new(&d.join("app")) };
        st.ops.set_root(&d);
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let (sa, sb) = (s(&a), s(&b));
        for p in [&a, &b] {
            st.cache.put_listing(&s(p), &listing::list_dir(p).unwrap());
        }
        let was = fsmove::stamp(&a.join("2.jpg")).unwrap();
        st.cache.put_thumbs(&[cache::NewThumb { path: &s(&a.join("2.jpg")), dir: &sa, size: was.size, mtime: was.mtime, jpeg: Some(b"t"), dur: None, fver: None, taken: Some("2024-01-01 00:00:00") }]);
        let gen = st.sched.begin(&sa);
        let then = st.ops.changes();
        let plan = st.ops.plan_move(&a.join("2.jpg"), (Some(was.size), Some(was.mtime)), &b).unwrap();
        let o = st.ops.run(plan.id, false, &|_, _| {}).unwrap();
        let (folders, touched) = after(&st, &o);
        assert_eq!(touched, [sa.clone(), sb.clone()]);
        let names = |l: &ListingOut| l.files.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        assert_eq!((names(&folders[0]), folders[0].gen), (vec!["1.jpg".to_string(), "3.jpg".into()], gen), "the current folder, also for the scheduler");
        assert_eq!((names(&folders[1]), folders[1].files[0].state, folders[1].files[0].taken.as_deref()), (vec!["2.jpg".to_string()], 1, Some("2024-01-01 00:00:00")), "with its thumbnail");
        // A folder listed before the move does not bring the photo back.
        assert!(st.ops.still(then, || ()).is_none());
        assert!(st.cache.get_listing(&sa).unwrap().files.iter().all(|f| f.name != "2.jpg"));
        assert_eq!(st.cache.get_listing(&sa).unwrap().files.len(), 2);
        let o = Outcome { removed: vec![s(&b.join("2.jpg"))], ..Default::default() };
        assert!(after(&st, &o).0[0].files.is_empty());
        assert!(st.cache.get_thumb(&s(&b.join("2.jpg"))).is_none());
        std::fs::remove_dir_all(&d).ok();
    }

    /// The selected photo's capture time is read on its own (old cache rows have
    /// none yet), kept for the same file version, and an unreadable file is an
    /// error, not "no record".
    #[test]
    fn capture_time_of_one_file() {
        let d = std::env::temp_dir().join(format!("pv-lib-taken-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        let cache = Cache::open(&d.join("cache")).unwrap();
        let no = || Arc::new(AtomicBool::new(false));
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([9, 9, 9]));
        let p = d.join("a.jpg");
        std::fs::write(&p, crate::thumb::tests::exif_jpeg(&img, 1, Some("2024:08:01 12:34:56"), None)).unwrap();
        let ps = p.to_string_lossy().to_string();
        let src = reader::Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap();
        // A row from before capture times were kept.
        cache.put_thumbs(&[cache::NewThumb { path: &ps, dir: &d.to_string_lossy(), size: src.size, mtime: src.mtime, jpeg: Some(b"x"), dur: None, fver: None, taken: None }]);
        assert_eq!(cache.taken_missing(&d.to_string_lossy()).len(), 1);
        assert_eq!(views::taken_of_file(&cache, &ps, no()).unwrap(), "2024-08-01 12:34:56");
        assert!(cache.taken_missing(&d.to_string_lossy()).is_empty(), "kept");
        assert_eq!(cache.taken_known(&d.to_string_lossy()), [(ps.to_string(), "2024-08-01 12:34:56".to_string())]);
        let plain = d.join("b.jpg");
        img.save(&plain).unwrap();
        assert_eq!(views::taken_of_file(&cache, &plain.to_string_lossy(), no()).unwrap(), "");
        assert!(views::taken_of_file(&cache, &d.join("gone.jpg").to_string_lossy(), no()).is_err());
        std::fs::remove_dir_all(d).ok();
    }

    /// Dates of a folder being read when the user moves on: never told to be all
    /// (the photos not read yet would be shown as having no date). Later the rest is
    /// read, and all are told, also those read before.
    #[test]
    fn a_lookup_of_dates_that_is_stopped_is_not_complete() {
        let d = std::env::temp_dir().join(format!("pv-lib-dates-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        let cache = Cache::open(&d.join("cache")).unwrap();
        let dir = d.to_string_lossy().to_string();
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([9, 9, 9]));
        for k in 1..=5 {
            let p = d.join(format!("{k}.jpg"));
            std::fs::write(&p, crate::thumb::tests::exif_jpeg(&img, 1, Some(&format!("2024:08:0{k} 12:00:00")), None)).unwrap();
            let src = reader::Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap();
            cache.put_thumbs(&[cache::NewThumb { path: &p.to_string_lossy(), dir: &dir, size: src.size, mtime: src.mtime, jpeg: Some(b"x"), dur: None, fver: None, taken: None }]);
        }
        let told = std::cell::RefCell::new(Vec::new());
        // Stopped at each of the files: before it, or (the last) while it is read.
        let mut left = 5;
        for at in [2, 1, 3] {
            let (cancel, n) = (Arc::new(AtomicBool::new(false)), std::cell::Cell::new(0));
            let wait = || {
                n.set(n.get() + 1);
                cancel.store(n.get() == at, std::sync::atomic::Ordering::Relaxed);
            };
            let r = read_missing_dates(&cache, &dir, &cancel, wait, |i, all| told.borrow_mut().push((i.len(), all)));
            assert_eq!(r.0, left);
            assert!(told.borrow().iter().all(|t| !t.1), "stopped at file {at}: {told:?}");
            left = cache.taken_missing(&dir).len();
        }
        assert!((1..5).contains(&left), "some read, not all: {left}");
        let r = read_missing_dates(&cache, &dir, &Arc::new(AtomicBool::new(false)), || (), |i, all| told.borrow_mut().push((i.len(), all)));
        assert_eq!((r.0, told.borrow().last()), (left, Some(&(5, true))));
        assert!(cache.taken_missing(&dir).is_empty());
        std::fs::remove_dir_all(d).ok();
    }
    use listing::FileEntry;

    /// Photos on screen in another folder: names only, videos too, and not those
    /// the cache already has (they are reported, not made again).
    #[test]
    fn photos_shown_in_other_folders() {
        let d = std::env::temp_dir().join(format!("pv-lib-shown-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        let cache = Cache::open(&d.join("cache")).unwrap();
        let p = |n: &str| join("/b", n); // (the OS's separator)
        let (done, bad) = (p("done.jpg"), p("bad.jpg"));
        cache.put_thumbs(&[
            cache::NewThumb { path: &done, dir: "/b", size: 1, mtime: 1, jpeg: Some(b"x"), dur: None, fver: None, taken: None },
            cache::NewThumb { path: &bad, dir: "/b", size: 1, mtime: 1, jpeg: None, dur: None, fver: None, taken: None },
        ]);
        let names = ["new.jpg", "done.jpg", "bad.jpg", "clip.mov", "../x.jpg", "a/b.jpg", "a\\b.jpg", "notes.txt"];
        let (items, known) = shown_items(&cache, vec![ShownPart { dir: "/b".into(), names: names.iter().map(|n| n.to_string()).collect() }]);
        let paths: Vec<_> = items.iter().map(|(dir, i)| (dir.clone(), i.path.clone(), i.kind)).collect();
        assert_eq!(paths, [("/b".to_string(), p("new.jpg"), listing::Kind::Jpeg), ("/b".to_string(), p("clip.mov"), listing::Kind::Video)]);
        assert_eq!(known, [(done, 1), (bad, 2)]);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn only_the_two_store_pages_can_be_opened() {
        assert!(store_url("heif").unwrap().ends_with("9PMMSR1CGPWG"));
        assert!(store_url("hevc").unwrap().ends_with("9NMZLZ57R3T7"));
        assert_eq!(store_url("https://example.com"), None);
        assert_eq!(store_url(""), None);
    }

    fn l(files: &[(&str, Option<u64>)]) -> Listing {
        Listing {
            dirs: vec![],
            files: files.iter().map(|&(n, s)| FileEntry { name: n.into(), size: s, mtime: s.map(|s| s as i64) }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn size_check_finds_changed_files() {
        let dir = "/p";
        let mut rows = HashMap::new();
        rows.insert(join(dir, "b.jpg"), (5u64, 5i64, true));
        let full = l(&[("a.jpg", Some(1)), ("b.jpg", Some(5)), ("c.jpg", Some(9))]);
        // Everything as shown / as cached; c was never seen: nothing to redo.
        assert!(!files_changed(dir, &l(&[("a.jpg", Some(1)), ("b.jpg", None), ("c.jpg", None)]), &full, &rows));
        // a changed since the listing we showed.
        assert!(files_changed(dir, &l(&[("a.jpg", Some(2)), ("b.jpg", None), ("c.jpg", None)]), &full, &rows));
        // b's size was unknown, but its cached thumbnail is of another version.
        rows.insert(join(dir, "b.jpg"), (4, 4, true));
        assert!(files_changed(dir, &l(&[("a.jpg", Some(1)), ("b.jpg", None), ("c.jpg", None)]), &full, &rows));
    }
}
