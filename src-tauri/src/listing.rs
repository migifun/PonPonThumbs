//! Folder listing.
//!
//! Two ways, because on a router-attached HDD (SMB) they cost very different amounts:
//!
//! * `list_names_cancellable` — names and file/folder type only. One cheap round trip
//!   (788 entries: ~0.3 s on a router-attached HDD). Sizes/times are left unknown (`None`);
//!   the thumbnail workers learn them when they open each file anyway.
//! * `list_dir_cancellable` — names + sizes + modification times. The server has to
//!   look up every file's metadata on the disk (~40 ms each when cold: 788 entries
//!   took ~30 s). Used only in the background, to notice files that changed.
//!   On macOS this uses `getattrlistbulk`; elsewhere `read_dir` + metadata (free on
//!   Windows, where the enumeration already carries it).
//!
//! Only reads. Never writes to the listed folder.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::Path;
use std::sync::atomic::{self, AtomicBool};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Jpeg,
    Heic,
    Other, // png / gif / webp / bmp / tiff …
    /// mov / mp4 / m4v (incl. the .MOV half of a Live Photo): duration + one frame.
    Video,
    /// camera RAW: the pictures embedded in it (see `crate::raw`).
    Raw,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    /// `None` until known (names-only listing).
    #[serde(default)]
    pub size: Option<u64>,
    /// Modification time in milliseconds since the Unix epoch; `None` until known.
    #[serde(default)]
    pub mtime: Option<i64>,
}

impl Listing {
    /// Same folders and same file names (sizes/times ignored).
    /// Not by an older version, which left out files that are shown now?
    pub fn complete(&self) -> bool {
        self.kinds >= KINDS
    }

    pub fn same_names(&self, other: &Listing) -> bool {
        self.dirs == other.dirs
            && self.files.len() == other.files.len()
            && self.files.iter().zip(&other.files).all(|(a, b)| a.name == b.name)
    }

    /// Fills unknown sizes/times from an earlier listing of the same folder.
    pub fn with_known_from(mut self, prev: Option<&Listing>) -> Listing {
        let Some(prev) = prev else { return self };
        let old: std::collections::HashMap<&str, &FileEntry> = prev.files.iter().map(|f| (f.name.as_str(), f)).collect();
        for f in &mut self.files {
            if f.size.is_none() {
                if let Some(o) = old.get(f.name.as_str()) {
                    f.size = o.size;
                    f.mtime = o.mtime;
                }
            }
        }
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Listing {
    pub dirs: Vec<String>,
    pub files: Vec<FileEntry>, // image files only
    /// Which files were looked for (`KINDS` when it was listed). In the cache of an older
    /// version: 0, and the kinds this one knows more are missing.
    #[serde(default)]
    pub kinds: u32,
}

/// Goes up when more kinds of files are listed. 1: camera RAW files.
pub const KINDS: u32 = 1;

impl Default for Listing {
    fn default() -> Self {
        Listing { dirs: vec![], files: vec![], kinds: KINDS }
    }
}

pub fn image_kind(name: &str) -> Option<Kind> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" => Some(Kind::Jpeg),
        "heic" | "heif" | "hif" => Some(Kind::Heic),
        "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" => Some(Kind::Other),
        "mov" | "mp4" | "m4v" => Some(Kind::Video),
        e if crate::raw::EXTENSIONS.contains(&e) => Some(Kind::Raw),
        _ => None,
    }
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("$RECYCLE") || name == "System Volume Information"
}

/// "IMG_2.jpg" < "IMG_10.jpg", case-insensitive.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let mut na = String::new();
                    while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                        na.push(c);
                        ai.next();
                    }
                    let mut nb = String::new();
                    while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                        nb.push(c);
                        bi.next();
                    }
                    let ta = na.trim_start_matches('0');
                    let tb = nb.trim_start_matches('0');
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    let la = ca.to_lowercase().next().unwrap_or(ca);
                    let lb = cb.to_lowercase().next().unwrap_or(cb);
                    if la != lb {
                        return la.cmp(&lb);
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

pub fn list_dir(path: &Path) -> std::io::Result<Listing> {
    list_dir_cancellable(path, &AtomicBool::new(false))
}

/// Names and types only — no per-file metadata (see the module docs). Sorted.
pub fn list_names_cancellable(path: &Path, cancel: &AtomicBool) -> std::io::Result<Listing> {
    crate::reader::simulate::delay(64 * 1024);
    check(cancel)?;
    let mut out = Listing::default();
    for (k, entry) in std::fs::read_dir(path)?.enumerate() {
        if k % 64 == 0 {
            check(cancel)?;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_hidden(&name) {
            continue;
        }
        // d_type from the enumeration; only symlinks (rare) need a lookup.
        let Ok(ft) = entry.file_type() else { continue };
        let is_dir = if ft.is_symlink() {
            std::fs::metadata(entry.path()).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            ft.is_dir()
        };
        if is_dir {
            out.dirs.push(name);
        } else if image_kind(&name).is_some() {
            // Windows' enumeration already carries size and time: free to keep.
            #[cfg(windows)]
            let (size, mtime) = match entry.metadata() {
                Ok(md) => (Some(md.len()), Some(system_time_ms(md.modified()))),
                Err(_) => (None, None),
            };
            #[cfg(not(windows))]
            let (size, mtime) = (None, None);
            out.files.push(FileEntry { name, size, mtime });
        }
    }
    out.dirs.sort_by(|a, b| natural_cmp(a, b));
    out.files.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(out)
}

/// Like `list_dir`, but gives up with `Interrupted` soon after `cancel` is set
/// (checked between batches of entries), e.g. when the user moves to another folder.
pub fn list_dir_cancellable(path: &Path, cancel: &AtomicBool) -> std::io::Result<Listing> {
    crate::reader::simulate::delay(64 * 1024);
    check(cancel)?;
    #[cfg(target_os = "macos")]
    let mut listing = match macos::list_bulk(path, cancel) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Err(e),
        Err(e) => {
            log::warn!("getattrlistbulk failed ({e}), falling back to read_dir");
            list_std(path, cancel)?
        }
    };
    #[cfg(not(target_os = "macos"))]
    let mut listing = list_std(path, cancel)?;

    listing.dirs.sort_by(|a, b| natural_cmp(a, b));
    listing.files.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(listing)
}

pub fn system_time_ms(t: std::io::Result<std::time::SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn check(cancel: &AtomicBool) -> std::io::Result<()> {
    if cancel.load(atomic::Ordering::Relaxed) {
        Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "listing cancelled"))
    } else {
        Ok(())
    }
}

/// Names + sizes + times, one file at a time, checking for cancellation before
/// each file. On a slow server each lookup can take ~40 ms, so this is what the
/// background size check uses: it stops within one lookup when the user moves on.
/// (`getattrlistbulk` would be one call per ~200 files: seconds without a check.)
pub fn list_sizes_cancellable(path: &Path, cancel: &AtomicBool) -> std::io::Result<Listing> {
    crate::reader::simulate::delay(64 * 1024);
    let mut l = list_std(path, cancel)?;
    l.dirs.sort_by(|a, b| natural_cmp(a, b));
    l.files.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(l)
}

pub fn list_std(path: &Path, cancel: &AtomicBool) -> std::io::Result<Listing> {
    let mut out = Listing::default();
    for entry in std::fs::read_dir(path)? {
        check(cancel)?;
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_hidden(&name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        let is_dir = if ft.is_symlink() {
            std::fs::metadata(entry.path()).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            ft.is_dir()
        };
        if is_dir {
            out.dirs.push(name);
        } else if image_kind(&name).is_some() {
            // On Windows this comes from the directory enumeration itself (no extra round trip).
            let Ok(md) = entry.metadata() else { continue };
            crate::reader::simulate::stat_cost();
            out.files.push(FileEntry {
                name,
                size: Some(md.len()),
                mtime: Some(system_time_ms(md.modified())),
            });
        }
    }
    Ok(out)
}

/// Is the folder on a network volume? Used to pick how many files we read at once.
pub fn is_network_path(path: &Path) -> bool {
    if crate::reader::simulate::enabled() {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return false };
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return false;
        }
        (st.f_flags & libc::MNT_LOCAL as u32) == 0
    }
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        // UNC path (\\server\share) or mapped network drive.
        if s.starts_with("\\\\") && !s.starts_with("\\\\?\\") {
            return true;
        }
        windows_drive::is_remote(&s)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        false
    }
}

#[cfg(windows)]
mod windows_drive {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const DRIVE_REMOTE: u32 = 4;
    pub fn is_remote(path: &str) -> bool {
        let p = path.trim_start_matches("\\\\?\\");
        let mut chars = p.chars();
        match (chars.next(), chars.next()) {
            (Some(d), Some(':')) => {
                let root: Vec<u16> = format!("{d}:\\").encode_utf16().chain(Some(0)).collect();
                unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
            }
            _ => false,
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;

    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VLNK: u32 = 5;
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;

    struct Fd(libc::c_int);
    impl Drop for Fd {
        fn drop(&mut self) {
            unsafe { libc::close(self.0) };
        }
    }

    fn rd_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_ne_bytes(buf[off..off + 4].try_into().unwrap())
    }
    fn rd_i32(buf: &[u8], off: usize) -> i32 {
        i32::from_ne_bytes(buf[off..off + 4].try_into().unwrap())
    }
    fn rd_i64(buf: &[u8], off: usize) -> i64 {
        i64::from_ne_bytes(buf[off..off + 8].try_into().unwrap())
    }

    pub fn list_bulk(path: &Path, cancel: &AtomicBool) -> std::io::Result<Listing> {
        let c = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "nul in path"))?;
        // Read-only open of the directory itself.
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = Fd(fd);

        let mut al: libc::attrlist = unsafe { std::mem::zeroed() };
        al.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        al.commonattr = libc::ATTR_CMN_RETURNED_ATTRS
            | libc::ATTR_CMN_NAME
            | ATTR_CMN_ERROR
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_MODTIME;
        al.fileattr = libc::ATTR_FILE_DATALENGTH;

        // Small batches: on a slow server each call can take a while, and we check
        // for cancellation between calls.
        let mut buf = vec![0u8; 16 * 1024];
        let mut out = Listing::default();
        let mut symlinks = Vec::new();
        loop {
            check(cancel)?;
            let n = unsafe {
                libc::getattrlistbulk(
                    fd.0,
                    &mut al as *mut _ as *mut libc::c_void,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                    0,
                )
            };
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if n == 0 {
                break;
            }
            let mut entry = 0usize;
            for _ in 0..n {
                let len = rd_u32(&buf, entry) as usize;
                let mut f = entry + 4;
                // attribute_set_t: 5 x u32
                let common = rd_u32(&buf, f);
                let file_attrs = rd_u32(&buf, f + 12);
                f += 20;
                let mut err = 0;
                if common & ATTR_CMN_ERROR != 0 {
                    err = rd_u32(&buf, f);
                    f += 4;
                }
                let mut name = String::new();
                if common & libc::ATTR_CMN_NAME != 0 {
                    let off = rd_i32(&buf, f);
                    let start = (f as isize + off as isize) as usize;
                    if let Ok(s) = CStr::from_bytes_until_nul(&buf[start..entry + len]) {
                        name = s.to_string_lossy().into_owned();
                    }
                    f += 8;
                }
                let mut objtype = 0;
                if common & libc::ATTR_CMN_OBJTYPE != 0 {
                    objtype = rd_u32(&buf, f);
                    f += 4;
                }
                let mut mtime = 0i64;
                if common & libc::ATTR_CMN_MODTIME != 0 {
                    let sec = rd_i64(&buf, f);
                    let nsec = rd_i64(&buf, f + 8);
                    mtime = sec * 1000 + nsec / 1_000_000;
                    f += 16;
                }
                let mut size = 0u64;
                if file_attrs & libc::ATTR_FILE_DATALENGTH != 0 {
                    size = rd_i64(&buf, f) as u64;
                }
                entry += len;

                if err != 0 || name.is_empty() || is_hidden(&name) {
                    continue;
                }
                match objtype {
                    VDIR => out.dirs.push(name),
                    VREG if image_kind(&name).is_some() => {
                        crate::reader::simulate::stat_cost();
                        out.files.push(FileEntry { name, size: Some(size), mtime: Some(mtime) })
                    }
                    VLNK => symlinks.push(name),
                    _ => {}
                }
            }
        }
        // Symlinks are rare on photo drives; resolve them one by one.
        for name in symlinks {
            if let Ok(md) = std::fs::metadata(path.join(&name)) {
                if md.is_dir() {
                    out.dirs.push(name);
                } else if image_kind(&name).is_some() {
                    out.files.push(FileEntry { size: Some(md.len()), mtime: Some(system_time_ms(md.modified())), name });
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort() {
        let mut v = vec!["IMG_10.jpg", "img_2.jpg", "IMG_1.jpg", "a", "B"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["a", "B", "IMG_1.jpg", "img_2.jpg", "IMG_10.jpg"]);
    }

    #[test]
    fn bulk_matches_std() {
        let dir = std::env::temp_dir().join(format!("pv-list-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub 2")).unwrap();
        std::fs::create_dir_all(dir.join("sub10")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join("b.JPG"), b"12345").unwrap();
        std::fs::write(dir.join("a.heic"), b"1").unwrap();
        std::fs::write(dir.join("notes.txt"), b"1").unwrap();
        let a = list_dir(&dir).unwrap();
        let mut b = list_std(&dir, &AtomicBool::new(false)).unwrap();
        b.dirs.sort_by(|a, b| natural_cmp(a, b));
        b.files.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        let n = list_names_cancellable(&dir, &AtomicBool::new(false));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(a, b);
        assert_eq!(a.dirs, vec!["sub 2", "sub10"]);
        assert_eq!(a.files[1].name, "b.JPG");
        assert_eq!(a.files[1].size, Some(5));
        assert!(a.files[1].mtime.unwrap() > 1_600_000_000_000);
        let n = n.unwrap();
        assert!(n.same_names(&a));
        // Names only, except on Windows, where the enumeration carries the size for free.
        let want = if cfg!(windows) { Some(5) } else { None };
        assert_eq!(n.files[1].size, want);
    }

    #[test]
    fn listing_can_be_cancelled() {
        let dir = std::env::temp_dir();
        let e = list_dir_cancellable(&dir, &AtomicBool::new(true)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
    }

    #[test]
    fn names_listing_can_be_cancelled() {
        let dir = std::env::temp_dir();
        let e = list_names_cancellable(&dir, &AtomicBool::new(true)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
    }

    /// A router-attached HDD answers "which names" at once but needs ~40 ms per file
    /// for sizes/times. Simulated here: the names listing must not pay that cost.
    #[test]
    fn names_listing_does_not_wait_for_slow_metadata() {
        let dir = std::env::temp_dir().join(format!("pv-list-slow-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for i in 0..40 {
            std::fs::write(dir.join(format!("IMG_{i}.JPG")), b"x").unwrap();
        }
        crate::reader::simulate::set_stat_ms_for_thread(Some(20));
        let t = std::time::Instant::now();
        let names = list_names_cancellable(&dir, &AtomicBool::new(false)).unwrap();
        let names_t = t.elapsed();
        let t = std::time::Instant::now();
        let full = list_dir_cancellable(&dir, &AtomicBool::new(false)).unwrap();
        let full_t = t.elapsed();
        crate::reader::simulate::set_stat_ms_for_thread(None);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(names.files.len(), 40);
        assert_eq!(names.dirs, vec!["sub"]);
        assert!(names.same_names(&full));
        assert!(names.files.iter().all(|f| cfg!(windows) || f.size.is_none()));
        assert!(full.files.iter().all(|f| f.size == Some(1)));
        assert!(full_t >= std::time::Duration::from_millis(800), "simulated cost applies: {full_t:?}");
        assert!(names_t < std::time::Duration::from_millis(200), "names are fast: {names_t:?}");
    }

    /// Moving on to another folder stops the background size check within about one
    /// file lookup, not after a whole batch.
    #[test]
    fn size_check_stops_quickly_when_cancelled() {
        let dir = std::env::temp_dir().join(format!("pv-list-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..300 {
            std::fs::write(dir.join(format!("IMG_{i}.JPG")), b"x").unwrap();
        }
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            c2.store(true, atomic::Ordering::Relaxed);
            std::time::Instant::now()
        });
        crate::reader::simulate::set_stat_ms_for_thread(Some(20));
        let r = list_sizes_cancellable(&dir, &cancel);
        let stopped = std::time::Instant::now();
        crate::reader::simulate::set_stat_ms_for_thread(None);
        let asked = canceller.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        let late = stopped.saturating_duration_since(asked);
        // One lookup is 20 ms here; a whole batch (~200 files) would be ~4 s. The margin
        // is wide because shared CI machines can pause a thread for 100 ms or more.
        assert!(late < std::time::Duration::from_millis(500), "stopped {late:?} after the cancel");
    }

    #[test]
    fn known_sizes_are_kept_for_same_names() {
        let e = |n: &str, s: Option<u64>| FileEntry { name: n.into(), size: s, mtime: s.map(|s| s as i64) };
        let prev = Listing { dirs: vec![], files: vec![e("a.jpg", Some(1)), e("b.jpg", Some(2))], ..Default::default() };
        let names = Listing { dirs: vec![], files: vec![e("a.jpg", None), e("c.jpg", None)], ..Default::default() };
        assert!(!names.same_names(&prev));
        let m = names.with_known_from(Some(&prev));
        assert_eq!(m.files, vec![e("a.jpg", Some(1)), e("c.jpg", None)]);
        // Listings cached by older versions (plain numbers) still load.
        let old: Listing = serde_json::from_str(r#"{"dirs":["d"],"files":[{"name":"a.jpg","size":5,"mtime":7}]}"#).unwrap();
        assert_eq!(old.files[0], FileEntry { name: "a.jpg".into(), size: Some(5), mtime: Some(7) });
        let no_size: Listing = serde_json::from_str(r#"{"dirs":[],"files":[{"name":"a.jpg"}]}"#).unwrap();
        assert_eq!(no_size.files[0].size, None);
    }

    #[test]
    fn videos_are_listed() {
        assert_eq!(image_kind("IMG_0001.MOV"), Some(Kind::Video));
        assert_eq!(image_kind("clip.mp4"), Some(Kind::Video));
        assert_eq!(image_kind("clip.m4v"), Some(Kind::Video));
        assert_eq!(image_kind("clip.avi"), None);
    }

    #[test]
    fn tiff_is_listed_everywhere() {
        assert_eq!(image_kind("scan.TIF"), Some(Kind::Other));
        assert_eq!(image_kind("scan.tiff"), Some(Kind::Other));
    }
}
