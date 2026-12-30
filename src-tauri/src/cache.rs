//! Thumbnail + folder-listing cache in a single SQLite file on the local disk
//! (app data folder). Nothing is ever written next to the photos.
//!
//! * A thumbnail is valid while the photo's path, size and modification time match.
//! * Everything stored counts toward the cap (2 GB): thumbnail data of every format,
//!   "could not make one" markers, per-row overhead and cached folder listings.
//!   Least recently viewed folders go first.

use crate::listing::Listing;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

pub const LIMIT_BYTES: i64 = 2 * 1024 * 1024 * 1024;
const MAX_DIR_ROWS: i64 = 20_000;
/// Approximate SQLite cost of a row besides its blob and path (key, index entries, integers).
const ROW_OVERHEAD: i64 = 96;

pub struct Cache {
    write: Mutex<Connection>,
    read: Mutex<Connection>,
    total: AtomicI64,
    limit: i64,
}

fn row_bytes(path: &str, data: Option<&[u8]>) -> i64 {
    data.map_or(0, |d| d.len() as i64) + path.len() as i64 * 2 + ROW_OVERHEAD
}

/// Both sums are answered from the (atime, bytes) indexes, never touching the
/// image data, so this stays cheap even for a full 2 GB cache.
const TOTAL_SQL: &str = "SELECT (SELECT COALESCE(SUM(bytes),0) FROM thumbs INDEXED BY thumbs_atime_bytes)
     + (SELECT COALESCE(SUM(bytes),0) FROM dirs INDEXED BY dirs_atime_bytes)";

fn listing_bytes(dir: &str, json: &str) -> i64 {
    // UTF-8 byte lengths, same as `length(CAST(x AS BLOB))` in SQL.
    json.len() as i64 + dir.len() as i64 + ROW_OVERHEAD
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThumbState {
    Missing,
    Ready,
    Failed,
}

pub struct NewThumb<'a> {
    pub path: &'a str,
    pub dir: &'a str,
    pub size: u64,
    pub mtime: i64,
    /// None = could not make a thumbnail (remembered so we don't retry until the file changes)
    pub jpeg: Option<&'a [u8]>,
    /// Videos: duration in ms.
    pub dur: Option<u64>,
    /// Videos: `thumb::VideoMeta::fver` (None for photos).
    pub fver: Option<i64>,
    /// Capture time (see `crate::taken`): None = not looked for, "" = none recorded.
    pub taken: Option<&'a str>,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn open_conn(path: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA cache_size=-16000;",
    )?;
    Ok(c)
}

impl Cache {
    pub fn open(dir: &Path) -> rusqlite::Result<Self> {
        Self::open_with_limit(dir, LIMIT_BYTES)
    }

    pub fn open_with_limit(dir: &Path, limit: i64) -> rusqlite::Result<Self> {
        std::fs::create_dir_all(dir).ok();
        let file = dir.join("cache.sqlite3");
        let write = open_conn(&file)?;
        write.execute_batch(
            "CREATE TABLE IF NOT EXISTS thumbs(
                path  TEXT PRIMARY KEY,
                dir   TEXT NOT NULL,
                size  INTEGER NOT NULL,
                mtime INTEGER NOT NULL,
                data  BLOB,
                bytes INTEGER NOT NULL,
                atime INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS thumbs_dir ON thumbs(dir);
             DROP INDEX IF EXISTS thumbs_atime;
             CREATE INDEX IF NOT EXISTS thumbs_atime_bytes ON thumbs(atime, bytes);
             CREATE TABLE IF NOT EXISTS dirs(
                path  TEXT PRIMARY KEY,
                data  TEXT NOT NULL,
                atime INTEGER NOT NULL
             );",
        )?;
        // Older caches have no `bytes` column on dirs: add it and fill it once.
        let has_bytes: bool = write
            .prepare("SELECT 1 FROM pragma_table_info('dirs') WHERE name='bytes'")?
            .exists([])?;
        if !has_bytes {
            write.execute_batch(
                "ALTER TABLE dirs ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;
                 UPDATE dirs SET bytes = length(CAST(data AS BLOB)) + length(CAST(path AS BLOB)) + 96;",
            )?;
        }
        write.execute_batch("CREATE INDEX IF NOT EXISTS dirs_atime_bytes ON dirs(atime, bytes);")?;
        // Older caches have no video duration column.
        let has_dur: bool = write.prepare("SELECT 1 FROM pragma_table_info('thumbs') WHERE name='dur'")?.exists([])?;
        if !has_dur {
            write.execute_batch("ALTER TABLE thumbs ADD COLUMN dur INTEGER;")?;
        }
        // ...nor the video frame version (see `crate::thumb::VIDEO_FRAME_VERSION`).
        let has_fver: bool = write.prepare("SELECT 1 FROM pragma_table_info('thumbs') WHERE name='fver'")?.exists([])?;
        if !has_fver {
            write.execute_batch("ALTER TABLE thumbs ADD COLUMN fver INTEGER;")?;
        }
        // ...nor the capture time. Old rows keep NULL ("not looked for yet") and are
        // filled in later by a light pass (`taken_missing` / `set_taken`), without
        // making their thumbnails again.
        let has_taken: bool = write.prepare("SELECT 1 FROM pragma_table_info('thumbs') WHERE name='taken'")?.exists([])?;
        if !has_taken {
            write.execute_batch("ALTER TABLE thumbs ADD COLUMN taken TEXT;")?;
        }
        let total: i64 = write.query_row(TOTAL_SQL, [], |r| r.get(0))?;
        let read = open_conn(&file)?;
        Ok(Self { write: Mutex::new(write), read: Mutex::new(read), total: AtomicI64::new(total), limit })
    }

    pub fn limit(&self) -> i64 {
        self.limit
    }

    pub fn total_bytes(&self) -> i64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn get_listing(&self, dir: &str) -> Option<Listing> {
        let c = self.read.lock().unwrap();
        let s: Option<String> = c
            .query_row("SELECT data FROM dirs WHERE path=?", [dir], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        s.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn put_listing(&self, dir: &str, l: &Listing) {
        self.put_json(dir, &serde_json::to_string(l).unwrap_or_default());
    }

    pub(crate) fn put_json(&self, dir: &str, json: &str) {
        let mut c = self.write.lock().unwrap();
        let old: i64 = c
            .query_row("SELECT bytes FROM dirs WHERE path=?", [dir], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0);
        let bytes = listing_bytes(dir, json);
        if c
            .execute(
                "INSERT INTO dirs(path,data,atime,bytes) VALUES(?,?,?,?)
                 ON CONFLICT(path) DO UPDATE SET data=excluded.data, atime=excluded.atime, bytes=excluded.bytes",
                params![dir, json, now(), bytes],
            )
            .is_ok()
        {
            let delta = bytes - old;
            if self.total.fetch_add(delta, Ordering::Relaxed) + delta > self.limit {
                self.evict(&mut c);
            }
        }
    }

    /// Thumbnail state for every file of a folder, keyed by full path, checked against size+mtime.
    /// Also marks the folder as recently used (protects it from eviction).
    pub fn states_for_dir(&self, dir: &str) -> HashMap<String, (u64, i64, bool)> {
        {
            let c = self.write.lock().unwrap();
            let t = now();
            let _ = c.execute("UPDATE thumbs SET atime=? WHERE dir=? AND atime<?", params![t, dir, t - 60]);
            let _ = c.execute("UPDATE dirs SET atime=? WHERE path=?", params![t, dir]);
        }
        self.rows_for_dir(dir)
    }

    /// Like `states_for_dir`, but only reads (doesn't count as viewing the folder).
    fn rows_for_dir(&self, dir: &str) -> HashMap<String, (u64, i64, bool)> {
        // Which decoders are installed is asked only for folders with a video that
        // lacked one (asking Windows can take a moment; most folders have none).
        let lacking = self
            .read
            .lock()
            .unwrap()
            .prepare_cached("SELECT 1 FROM thumbs WHERE dir=?1 AND data IS NULL AND fver < 0 LIMIT 1")
            .and_then(|mut st| st.exists([dir]))
            .unwrap_or(false);
        let codes = if lacking { crate::thumb::installed_codec_codes() } else { Vec::new() };
        self.rows_for_dir_with(dir, crate::thumb::VIDEO_FRAME_VERSION, &codes)
    }

    /// A video stored "without a frame" counts as not done, so it is tried again,
    /// when the app that stored it could not make frames yet (frame version 0 up to
    /// `version - 1`, or none: rows from before the column, recognised as videos by
    /// their name), or when the decoder it lacked is installed now (`codes`).
    fn rows_for_dir_with(&self, dir: &str, version: i64, codes: &[i64]) -> HashMap<String, (u64, i64, bool)> {
        let c = self.read.lock().unwrap();
        let mut out = HashMap::new();
        // Plain integers from this program, so they can go into the text.
        let codes = codes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT path,size,mtime,data IS NOT NULL FROM thumbs WHERE dir=?1
               AND NOT (data IS NULL AND lower(substr(path,-4)) IN ('.mov','.mp4','.m4v')
                        AND (COALESCE(fver,0) BETWEEN 0 AND ?2 - 1 OR fver IN ({codes})))"
        );
        if let Ok(mut st) = c.prepare_cached(&sql) {
            if let Ok(rows) = st.query_map(params![dir, version], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)?, r.get::<_, bool>(3)?))
            }) {
                for (p, s, m, ok) in rows.flatten() {
                    out.insert(p, (s, m, ok));
                }
            }
        }
        out
    }

    /// Video durations (ms) and capture times stored for a folder.
    pub fn extras_for_dir(&self, dir: &str) -> HashMap<String, (Option<u64>, Option<String>)> {
        let c = self.read.lock().unwrap();
        let mut out = HashMap::new();
        if let Ok(mut st) =
            c.prepare_cached("SELECT path,dur,taken FROM thumbs WHERE dir=? AND (dur IS NOT NULL OR taken IS NOT NULL)")
        {
            if let Ok(rows) = st.query_map([dir], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?))
            }) {
                for (p, d, t) in rows.flatten() {
                    out.insert(p, (d.map(|d| d.max(0) as u64), t));
                }
            }
        }
        out
    }

    /// Rows of a folder whose capture time was never looked for (made before the
    /// column existed): (path, size, mtime).
    pub fn taken_missing(&self, dir: &str) -> Vec<(String, u64, i64)> {
        let c = self.read.lock().unwrap();
        let Ok(mut st) = c.prepare_cached("SELECT path,size,mtime FROM thumbs WHERE dir=? AND taken IS NULL") else {
            return Vec::new();
        };
        st.query_map([dir], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64, r.get::<_, i64>(2)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Stores capture times found later, only where the row still describes the same
    /// file version: (path, size, mtime, taken).
    pub fn set_taken(&self, items: &[(String, u64, i64, String)]) {
        let mut c = self.write.lock().unwrap();
        if let Ok(tx) = c.transaction() {
            for (path, size, mtime, taken) in items {
                let _ = tx.execute(
                    "UPDATE thumbs SET taken=?1 WHERE path=?2 AND size=?3 AND mtime=?4",
                    params![taken, path, *size as i64, mtime],
                );
            }
            let _ = tx.commit();
        };
    }

    /// The capture times known of a folder's files: (path, taken).
    pub fn taken_known(&self, dir: &str) -> Vec<(String, String)> {
        let c = self.read.lock().unwrap();
        let Ok(mut q) = c.prepare_cached("SELECT path, taken FROM thumbs WHERE dir=?1 AND taken IS NOT NULL") else { return Vec::new() };
        let rows = q.query_map([dir], |r| Ok((r.get(0)?, r.get(1)?)));
        rows.map(|r| r.flatten().collect()).unwrap_or_default()
    }

    /// How much of a folder's thumbnails are cached, judged only from the cache
    /// (the folder listing and thumbnails as they were when last seen). Never
    /// touches the folder itself. `raw`: RAW files count too (they are shown).
    pub fn folder_status(&self, dir: &str, raw: bool) -> FolderStatus {
        match self.get_listing(dir) {
            None => FolderStatus::None,
            // (An older version did not look for all the files that count now.)
            Some(l) if l.files.is_empty() && !l.complete() => FolderStatus::None,
            Some(l) => folder_status_of(dir, &l, &self.rows_for_dir(dir), raw),
        }
    }

    pub fn get_thumb(&self, path: &str) -> Option<Vec<u8>> {
        let c = self.read.lock().unwrap();
        c.query_row("SELECT data FROM thumbs WHERE path=? AND data IS NOT NULL", [path], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Stores a batch in one transaction, then evicts if over the limit.
    pub fn put_thumbs(&self, items: &[NewThumb]) {
        let mut c = self.write.lock().unwrap();
        let t = now();
        let mut delta = 0i64;
        if let Ok(tx) = c.transaction() {
            for it in items {
                let old: i64 = tx
                    .query_row("SELECT bytes FROM thumbs WHERE path=?", [it.path], |r| r.get(0))
                    .optional()
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                let bytes = row_bytes(it.path, it.jpeg);
                if tx
                    .execute(
                        "INSERT OR REPLACE INTO thumbs(path,dir,size,mtime,data,bytes,atime,dur,fver,taken) VALUES(?,?,?,?,?,?,?,?,?,?)",
                        params![
                            it.path,
                            it.dir,
                            it.size as i64,
                            it.mtime,
                            it.jpeg,
                            bytes,
                            t,
                            it.dur.map(|d| d as i64),
                            it.fver,
                            it.taken
                        ],
                    )
                    .is_ok()
                {
                    delta += bytes - old;
                }
            }
            if tx.commit().is_err() {
                return;
            }
        }
        let total = self.total.fetch_add(delta, Ordering::Relaxed) + delta;
        if total > self.limit {
            self.evict(&mut c);
        }
    }

    /// A photo was moved: its thumbnail and capture time go with it (`was`, `now`: size
    /// and time before and after), so nothing has to be read again.
    pub fn move_file(&self, from: &str, to: &str, to_dir: &str, was: (u64, i64), now_: (u64, i64)) {
        let mut c = self.write.lock().unwrap();
        let Ok(tx) = c.transaction() else { return };
        let bytes = |p: &str| tx.query_row("SELECT bytes FROM thumbs WHERE path=?", [p], |r| r.get::<_, i64>(0)).optional().ok().flatten();
        let before = bytes(from).unwrap_or(0) + bytes(to).unwrap_or(0);
        let longer = (to.len() as i64 - from.len() as i64) * 2;
        let _ = tx.execute("DELETE FROM thumbs WHERE path=?", [to]);
        let _ = tx.execute(
            "UPDATE thumbs SET path=?1, dir=?2, size=?3, mtime=?4, bytes=bytes+?5 WHERE path=?6 AND size=?7 AND mtime=?8",
            params![to, to_dir, now_.0 as i64, now_.1, longer, from, was.0 as i64, was.1],
        );
        let _ = tx.execute("DELETE FROM thumbs WHERE path=?", [from]); // (of another version)
        let after = bytes(to).unwrap_or(0);
        if tx.commit().is_ok() {
            self.total.fetch_add(after - before, Ordering::Relaxed);
        }
    }

    /// A photo was deleted.
    pub fn remove_file(&self, path: &str) {
        let c = self.write.lock().unwrap();
        let old: Option<i64> = c.query_row("SELECT bytes FROM thumbs WHERE path=?", [path], |r| r.get(0)).optional().ok().flatten();
        if let (Some(b), Ok(1)) = (old, c.execute("DELETE FROM thumbs WHERE path=?", [path])) {
            self.total.fetch_sub(b, Ordering::Relaxed);
        }
    }

    /// Deletes the least recently viewed thumbnails (and old listings) until we are
    /// at 90% of the limit, in one transaction. The total is counted once before and
    /// once after (both from indexes); in between, the sizes of the deleted rows are
    /// subtracted, so this never re-scans the cache. Called with the write lock held.
    fn evict(&self, c: &mut Connection) {
        let target = self.limit / 10 * 9;
        let before = c.query_row(TOTAL_SQL, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let mut over = before - target;
        let mut removed = 0usize;
        if over > 0 {
            let Ok(tx) = c.transaction() else { return };
            // Listings beyond the row cap go first (cheap, rarely matters).
            let extra: i64 = tx
                .query_row(
                    "SELECT COALESCE(SUM(bytes),0) FROM (SELECT bytes FROM dirs INDEXED BY dirs_atime_bytes
                     ORDER BY atime DESC LIMIT -1 OFFSET ?)",
                    [MAX_DIR_ROWS],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if extra > 0 {
                let _ = tx.execute(
                    "DELETE FROM dirs WHERE path IN (SELECT path FROM dirs ORDER BY atime DESC LIMIT -1 OFFSET ?)",
                    [MAX_DIR_ROWS],
                );
                over -= extra;
            }
            // Oldest thumbnails, walking the (atime, bytes) index only.
            let mut victims: Vec<i64> = Vec::new();
            if over > 0 {
                if let Ok(mut st) = tx.prepare("SELECT rowid, bytes FROM thumbs INDEXED BY thumbs_atime_bytes ORDER BY atime") {
                    if let Ok(mut rows) = st.query([]) {
                        while over > 0 {
                            let Ok(Some(r)) = rows.next() else { break };
                            let (id, b): (i64, i64) = (r.get(0).unwrap_or(0), r.get(1).unwrap_or(0));
                            victims.push(id);
                            over -= b;
                        }
                    }
                }
                if let Ok(mut del) = tx.prepare("DELETE FROM thumbs WHERE rowid=?") {
                    for id in &victims {
                        let _ = del.execute([id]);
                    }
                }
                removed = victims.len();
            }
            // Still over (almost no thumbnails left): drop old listings too.
            if over > 0 {
                let mut gone = Vec::new();
                if let Ok(mut st) = tx.prepare("SELECT rowid, bytes FROM dirs INDEXED BY dirs_atime_bytes ORDER BY atime") {
                    if let Ok(mut rows) = st.query([]) {
                        while over > 0 {
                            let Ok(Some(r)) = rows.next() else { break };
                            gone.push(r.get::<_, i64>(0).unwrap_or(0));
                            over -= r.get::<_, i64>(1).unwrap_or(0);
                        }
                    }
                }
                if let Ok(mut del) = tx.prepare("DELETE FROM dirs WHERE rowid=?") {
                    for id in &gone {
                        let _ = del.execute([id]);
                    }
                }
            }
            if tx.commit().is_err() {
                return;
            }
        }
        let after = c.query_row(TOTAL_SQL, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        self.total.store(after, Ordering::Relaxed);
        log::info!("cache: evicted {removed} thumbnails, {before} -> {after} bytes");
    }

    pub fn clear(&self) {
        let c = self.write.lock().unwrap();
        let _ = c.execute_batch("DELETE FROM thumbs; DELETE FROM dirs;");
        let _ = c.execute_batch("VACUUM;");
        self.total.store(0, Ordering::Relaxed);
    }
}

/// Cache status of one folder (its own photos, not subfolders).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderStatus {
    /// Never opened, or no thumbnail cached yet.
    None,
    /// Some thumbnails cached.
    Partial,
    /// Every photo has its thumbnail (or is known to have none).
    Full,
    /// Opened before and has no photos we would make thumbnails for.
    Empty,
}

pub fn folder_status_of(dir: &str, l: &Listing, rows: &HashMap<String, (u64, i64, bool)>, raw: bool) -> FolderStatus {
    let (mut total, mut done) = (0usize, 0usize);
    for f in &l.files {
        let kind = crate::listing::image_kind(&f.name).unwrap_or(crate::listing::Kind::Other);
        // Files we never read (e.g. HEIC on Windows, huge PNG) never get a thumbnail:
        // they count neither way.
        if crate::thumb::skip_reason(kind, f.size).is_some() || (!raw && kind == crate::listing::Kind::Raw) {
            continue;
        }
        total += 1;
        let path = Path::new(dir).join(&f.name).to_string_lossy().into_owned();
        if state_of(rows.get(&path), f.size, f.mtime) != ThumbState::Missing {
            done += 1;
        }
    }
    match done {
        _ if total == 0 => FolderStatus::Empty,
        0 => FolderStatus::None,
        n if n == total => FolderStatus::Full,
        _ => FolderStatus::Partial,
    }
}

/// `size`/`mtime` unknown (names-only listing) means "trust the cached row for now";
/// the background check with real sizes corrects it if the file changed.
pub fn state_of(entry: Option<&(u64, i64, bool)>, size: Option<u64>, mtime: Option<i64>) -> ThumbState {
    match entry {
        Some(&(s, m, ok)) if size.is_none_or(|x| x == s) && mtime.is_none_or(|x| x == m) => {
            if ok {
                ThumbState::Ready
            } else {
                ThumbState::Failed
            }
        }
        _ => ThumbState::Missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pv-cache-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d
    }

    fn exact_total(c: &Cache) -> i64 {
        c.write.lock().unwrap().query_row(TOTAL_SQL, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn roundtrip_and_validity() {
        let dir = tmp("rt");
        let c = Cache::open(&dir).unwrap();
        c.put_thumbs(&[NewThumb { path: "/x/a.jpg", dir: "/x", size: 10, mtime: 5, jpeg: Some(b"abc"), dur: None, fver: None, taken: None }]);
        let st = c.states_for_dir("/x");
        assert_eq!(state_of(st.get("/x/a.jpg"), Some(10), Some(5)), ThumbState::Ready);
        // Not listed yet: the cached row counts for now.
        assert_eq!(state_of(st.get("/x/a.jpg"), None, None), ThumbState::Ready);
        assert_eq!(state_of(st.get("/x/zz.jpg"), None, None), ThumbState::Missing);
        assert_eq!(state_of(st.get("/x/a.jpg"), Some(11), Some(5)), ThumbState::Missing);
        assert_eq!(c.get_thumb("/x/a.jpg").unwrap(), b"abc");
        assert_eq!(c.total_bytes(), exact_total(&c));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_moved_photo_keeps_its_thumbnail() {
        let dir = tmp("move");
        let c = Cache::open(&dir).unwrap();
        let t = |path, d| NewThumb { path, dir: d, size: 10, mtime: 5, jpeg: Some(b"abc"), dur: Some(7), fver: None, taken: Some("2024-01-01 00:00:00") };
        c.put_thumbs(&[t("/x/a.jpg", "/x"), t("/x/b.jpg", "/x"), t("/x/c.jpg", "/x"), t("/long/y/a.jpg", "/long/y")]);
        // (the drive there keeps times in coarser steps)
        c.move_file("/x/a.jpg", "/long/y/a.jpg", "/long/y", (10, 5), (10, 4));
        assert_eq!(c.get_thumb("/long/y/a.jpg").unwrap(), b"abc");
        assert!(c.get_thumb("/x/a.jpg").is_none());
        let row = c.states_for_dir("/long/y");
        assert_eq!(state_of(row.get("/long/y/a.jpg"), Some(10), Some(4)), ThumbState::Ready);
        assert_eq!(c.extras_for_dir("/long/y")["/long/y/a.jpg"], (Some(7), Some("2024-01-01 00:00:00".into())));
        // A thumbnail of another version of the file does not go along.
        c.move_file("/x/b.jpg", "/long/y/b.jpg", "/long/y", (11, 5), (11, 5));
        assert!(c.get_thumb("/x/b.jpg").is_none() && c.get_thumb("/long/y/b.jpg").is_none());
        c.remove_file("/x/c.jpg");
        c.remove_file("/x/none.jpg");
        assert!(c.states_for_dir("/x").is_empty());
        assert_eq!(c.total_bytes(), exact_total(&c));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn clear_removes_everything() {
        let dir = tmp("clear");
        let c = Cache::open(&dir).unwrap();
        c.put_thumbs(&[NewThumb { path: "/x/a.jpg", dir: "/x", size: 1, mtime: 1, jpeg: Some(b"abc"), dur: None, fver: None, taken: None }]);
        c.put_listing("/x", &Listing { dirs: vec!["sub".into()], files: vec![], ..Default::default() });
        assert!(c.total_bytes() > 0);
        c.clear();
        assert_eq!(c.total_bytes(), 0);
        assert_eq!(exact_total(&c), 0);
        assert!(c.get_thumb("/x/a.jpg").is_none());
        assert!(c.get_listing("/x").is_none());
        // Still usable afterwards, and reopening sees the same (empty) state.
        c.put_thumbs(&[NewThumb { path: "/x/b.jpg", dir: "/x", size: 1, mtime: 1, jpeg: Some(b"z"), dur: None, fver: None, taken: None }]);
        drop(c);
        let c = Cache::open(&dir).unwrap();
        assert!(c.get_thumb("/x/b.jpg").is_some());
        assert_eq!(c.total_bytes(), exact_total(&c));
        std::fs::remove_dir_all(dir).ok();
    }

    /// Everything counts toward the limit, failures and listings included, and eviction
    /// removes the least recently used folder first.
    #[test]
    fn eviction_keeps_under_limit() {
        let dir = tmp("evict");
        let limit = 200_000;
        let c = Cache::open_with_limit(&dir, limit).unwrap();
        let blob = vec![7u8; 3000];
        for folder in 0..10 {
            let d = format!("/photos/{folder}");
            let paths: Vec<String> = (0..10).map(|i| format!("{d}/{i}.heic")).collect();
            let rows: Vec<NewThumb> = paths
                .iter()
                .enumerate()
                .map(|(i, p)| NewThumb { path: p, dir: &d, size: 1, mtime: 1, jpeg: (i % 5 != 0).then_some(&blob[..]), dur: None, fver: None, taken: None })
                .collect();
            // Make older folders look older.
            c.put_thumbs(&rows);
            c.write.lock().unwrap().execute("UPDATE thumbs SET atime=? WHERE dir=?", params![folder, d]).unwrap();
            c.put_listing(&d, &Listing { dirs: vec![], files: vec![], ..Default::default() });
        }
        assert!(c.total_bytes() <= limit, "{} > {limit}", c.total_bytes());
        assert_eq!(c.total_bytes(), exact_total(&c));
        assert!(c.get_thumb("/photos/0/1.heic").is_none(), "oldest folder should be gone");
        assert!(c.get_thumb("/photos/9/1.heic").is_some(), "newest folder should stay");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_writers_keep_exact_total() {
        let dir = tmp("conc");
        let c = std::sync::Arc::new(Cache::open_with_limit(&dir, 400_000).unwrap());
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let c = c.clone();
                std::thread::spawn(move || {
                    let blob = vec![t as u8; 1000 + t * 100];
                    for round in 0..30 {
                        let d = format!("/t{t}");
                        let paths: Vec<String> = (0..5).map(|i| format!("{d}/{}.jpg", (round * 5 + i) % 40)).collect();
                        let rows: Vec<NewThumb> = paths
                            .iter()
                            .map(|p| NewThumb { path: p, dir: &d, size: 1, mtime: round, jpeg: Some(&blob[..]), dur: None, fver: None, taken: None })
                            .collect();
                        c.put_thumbs(&rows);
                        if round % 7 == 0 {
                            c.put_listing(&d, &Listing { dirs: vec![format!("r{round}")], files: vec![], ..Default::default() });
                        }
                        let _ = c.states_for_dir(&d);
                        let _ = c.get_thumb(&paths[0]);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(c.total_bytes(), exact_total(&c));
        assert!(c.total_bytes() <= 400_000);
        std::fs::remove_dir_all(dir).ok();
    }

    /// The size sums must come from the small indexes, never from the image data.
    #[test]
    fn totals_use_covering_indexes() {
        let dir = tmp("plan");
        let c = Cache::open(&dir).unwrap();
        let w = c.write.lock().unwrap();
        let mut st = w.prepare(&format!("EXPLAIN QUERY PLAN {TOTAL_SQL}")).unwrap();
        let plan: Vec<String> = st.query_map([], |r| r.get::<_, String>(3)).unwrap().flatten().collect();
        let joined = plan.join(" | ");
        assert!(joined.contains("COVERING INDEX thumbs_atime_bytes"), "{joined}");
        assert!(joined.contains("COVERING INDEX dirs_atime_bytes"), "{joined}");
        drop(st);
        drop(w);
        std::fs::remove_dir_all(dir).ok();
    }

    /// A big cache shrinks quickly (the old code re-counted all data every 500 rows,
    /// holding the write lock for seconds on a 2 GB cache).
    #[test]
    fn eviction_of_large_cache_is_fast() {
        let dir = tmp("bigevict");
        let blob = vec![42u8; 40 * 1024];
        {
            let c = Cache::open_with_limit(&dir, i64::MAX).unwrap();
            for batch in 0..60 {
                let d = format!("/big/{batch}");
                let paths: Vec<String> = (0..100).map(|i| format!("{d}/IMG_{i:04}.HEIC")).collect();
                let rows: Vec<NewThumb> =
                    paths.iter().map(|p| NewThumb { path: p, dir: &d, size: 1, mtime: 1, jpeg: Some(&blob[..]), dur: None, fver: None, taken: None }).collect();
                c.put_thumbs(&rows);
                c.write.lock().unwrap().execute("UPDATE thumbs SET atime=? WHERE dir=?", params![batch, d]).unwrap();
            }
        }
        // ~240 MB of thumbnails; now pretend the limit is 100 MB.
        let limit = 100 * 1024 * 1024;
        let c = Cache::open_with_limit(&dir, limit).unwrap();
        assert!(c.total_bytes() > 2 * limit);
        let t = std::time::Instant::now();
        c.put_thumbs(&[NewThumb { path: "/new/a.jpg", dir: "/new", size: 1, mtime: 1, jpeg: Some(b"x"), dur: None, fver: None, taken: None }]);
        let took = t.elapsed();
        eprintln!("eviction of ~240 MB cache took {took:?}");
        // Old algorithm: ~370 ms here; new: ~40 ms.
        assert!(took < std::time::Duration::from_millis(250), "eviction took {took:?}");
        assert!(c.total_bytes() <= limit / 10 * 9, "{}", c.total_bytes());
        assert_eq!(c.total_bytes(), exact_total(&c));
        assert!(c.get_thumb("/big/0/IMG_0000.HEIC").is_none());
        assert!(c.get_thumb("/big/59/IMG_0000.HEIC").is_some());
        assert!(c.get_thumb("/new/a.jpg").is_some());
        drop(c);
        std::fs::remove_dir_all(dir).ok();
    }

    /// Listing sizes are counted in bytes on both sides (Japanese names are 3 bytes/char).
    #[test]
    fn listing_bytes_match_sql_for_japanese_names() {
        let dir = tmp("jp");
        let c = Cache::open(&dir).unwrap();
        let l = Listing {
            dirs: vec!["旅行".into()],
            files: vec![crate::listing::FileEntry { name: "写真_一枚目.jpg".into(), size: Some(1), mtime: Some(1) }],
            ..Default::default()
        };
        for _ in 0..5 {
            c.put_listing("/写真/アルバム", &l);
        }
        assert_eq!(c.total_bytes(), exact_total(&c));
        let sql_bytes: i64 = c
            .write
            .lock()
            .unwrap()
            .query_row(
                "SELECT length(CAST(data AS BLOB)) + length(CAST(path AS BLOB)) + 96 FROM dirs",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(c.total_bytes(), sql_bytes);
        std::fs::remove_dir_all(dir).ok();
    }

    /// Caches written by the previous version (no `bytes` on dirs) are upgraded in place.
    #[test]
    fn old_cache_is_migrated() {
        let dir = tmp("migrate");
        std::fs::create_dir_all(&dir).unwrap();
        {
            let c = Connection::open(dir.join("cache.sqlite3")).unwrap();
            c.execute_batch(
                "CREATE TABLE thumbs(path TEXT PRIMARY KEY, dir TEXT NOT NULL, size INTEGER NOT NULL,
                   mtime INTEGER NOT NULL, data BLOB, bytes INTEGER NOT NULL, atime INTEGER NOT NULL);
                 CREATE INDEX thumbs_atime ON thumbs(atime);
                 CREATE TABLE dirs(path TEXT PRIMARY KEY, data TEXT NOT NULL, atime INTEGER NOT NULL);
                 INSERT INTO dirs VALUES('/写真', '{\"dirs\":[],\"files\":[]}', 1);
                 INSERT INTO thumbs VALUES('/写真/a.jpg', '/写真', 1, 1, x'0102', 2, 1);",
            )
            .unwrap();
        }
        let c = Cache::open(&dir).unwrap();
        assert_eq!(c.total_bytes(), exact_total(&c));
        assert_eq!(c.total_bytes(), 2 + listing_bytes("/写真", "{\"dirs\":[],\"files\":[]}"));
        assert!(c.get_listing("/写真").is_some());
        // The video duration column was added: old rows have none, new ones keep theirs.
        assert!(c.extras_for_dir("/写真").is_empty());
        // ...nor capture times: old rows wait for the fill-in pass.
        assert_eq!(c.taken_missing("/写真").iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["/写真/a.jpg"]);
        c.put_thumbs(&[
            NewThumb { path: "/写真/v.MOV", dir: "/写真", size: 9, mtime: 9, jpeg: Some(b"f"), dur: Some(83_500), fver: Some(crate::thumb::VIDEO_FRAME_VERSION), taken: Some("@1722483296") },
            NewThumb { path: "/写真/w.mp4", dir: "/写真", size: 9, mtime: 9, jpeg: None, dur: Some(2_000), fver: Some(crate::thumb::VIDEO_FRAME_VERSION), taken: Some("") },
        ]);
        let d = c.extras_for_dir("/写真");
        assert_eq!(d.len(), 2);
        assert_eq!(d["/写真/v.MOV"], (Some(83_500), Some("@1722483296".to_string())));
        assert_eq!(d["/写真/w.mp4"], (Some(2_000), Some(String::new())));
        // Filled in later, only for the same file version.
        let a = c.taken_missing("/写真")[0].clone();
        c.set_taken(&[(a.0.clone(), a.1 + 1, a.2, "2024-08-01 12:34:56".into())]);
        assert_eq!(c.taken_missing("/写真").len(), 1, "file changed since: not stored");
        c.set_taken(&[(a.0.clone(), a.1, a.2, "2024-08-01 12:34:56".into())]);
        assert!(c.taken_missing("/写真").is_empty());
        assert_eq!(c.extras_for_dir("/写真")["/写真/a.jpg"], (None, Some("2024-08-01 12:34:56".to_string())));
        // A video stored without a frame counts as done for this version...
        let st = c.states_for_dir("/写真");
        assert_eq!(st.get("/写真/w.mp4"), Some(&(9, 9, false)));
        // ...but one stored by a version that could not make frames is tried again
        // (only matters where this version can: macOS and Windows).
        c.write.lock().unwrap().execute("UPDATE thumbs SET fver=NULL WHERE path='/写真/w.mp4'", []).unwrap();
        let st = c.states_for_dir("/写真");
        assert_eq!(st.contains_key("/写真/w.mp4"), crate::thumb::VIDEO_FRAME_VERSION == 0);
        assert!(st.contains_key("/写真/v.MOV"), "made frames stay");
        assert!(st.contains_key("/写真/a.jpg"), "photos are not affected");
        std::fs::remove_dir_all(dir).ok();
    }

    /// Judged only from the cache: the folders here don't even exist on disk.
    #[test]
    fn folder_status_from_cache_only() {
        use crate::listing::FileEntry;
        let dir = tmp("status");
        let c = Cache::open(&dir).unwrap();
        let d = "/nowhere/写真";
        assert_eq!(c.folder_status(d, true), FolderStatus::None, "never opened");
        let e = |n: &str, s: Option<u64>| FileEntry { name: n.into(), size: s, mtime: s.map(|s| s as i64) };
        let mut l = Listing { dirs: vec!["sub".into()], files: vec![e("a.jpg", Some(1)), e("b.jpg", None), e("c.png", Some(3))], ..Default::default() };
        c.put_listing(d, &l);
        assert_eq!(c.folder_status(d, true), FolderStatus::None, "nothing cached yet");
        let p = |n: &str| Path::new(d).join(n).to_string_lossy().into_owned();
        let (pa, pb, pc) = (p("a.jpg"), p("b.jpg"), p("c.png"));
        c.put_thumbs(&[NewThumb { path: &pa, dir: d, size: 1, mtime: 1, jpeg: Some(b"a"), dur: None, fver: None, taken: None }]);
        assert_eq!(c.folder_status(d, true), FolderStatus::Partial);
        // b's size is unknown in the listing: the cached row counts. c "could not be made" counts too.
        c.put_thumbs(&[
            NewThumb { path: &pb, dir: d, size: 2, mtime: 2, jpeg: Some(b"b"), dur: None, fver: None, taken: None },
            NewThumb { path: &pc, dir: d, size: 3, mtime: 3, jpeg: None, dur: None, fver: None, taken: None },
        ]);
        assert_eq!(c.folder_status(d, true), FolderStatus::Full);
        // a changed since its thumbnail was made.
        l.files[0] = e("a.jpg", Some(9));
        c.put_listing(d, &l);
        assert_eq!(c.folder_status(d, true), FolderStatus::Partial);
        // A huge PNG is never read: it counts neither way.
        l.files[0] = e("a.jpg", Some(1));
        let huge = Some(crate::reader::MAX_FULL_READ + 1);
        l.files.push(e("huge.png", huge));
        c.put_listing(d, &l);
        assert_eq!(c.folder_status(d, true), FolderStatus::Full);
        // ...so a folder of only such files has no mark, even with no thumbnail at all
        // (also what HEIC-only folders look like on Windows).
        let only = Listing { dirs: vec![], files: vec![e("huge.png", huge), e("huge2.tif", huge)], ..Default::default() };
        c.put_listing("/nowhere/only-huge", &only);
        assert_eq!(c.folder_status("/nowhere/only-huge", true), FolderStatus::Empty);
        let mixed = Listing { dirs: vec![], files: vec![e("huge.png", huge), e("new.jpg", Some(1))], ..Default::default() };
        c.put_listing("/nowhere/mixed", &mixed);
        assert_eq!(c.folder_status("/nowhere/mixed", true), FolderStatus::None, "no thumbnail yet: not partial");
        // Evicted / cleared thumbnails: back to "none".
        c.clear();
        c.put_listing(d, &l);
        assert_eq!(c.folder_status(d, true), FolderStatus::None);
        c.put_listing("/nowhere/empty", &Listing { dirs: vec!["x".into()], files: vec![], ..Default::default() });
        assert_eq!(c.folder_status("/nowhere/empty", true), FolderStatus::Empty);
        assert_eq!(serde_json::to_string(&FolderStatus::Partial).unwrap(), "\"partial\"");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn videos_without_a_frame_are_retried_when_they_should_be() {
        let dir = std::env::temp_dir().join(format!("pv-cache-fver-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let c = Cache::open(&dir).unwrap();
        let d = "/v";
        let row = |p: &'static str, jpeg: Option<&'static [u8]>, dur: Option<u64>, fver: Option<i64>| NewThumb {
            path: p,
            dir: d,
            size: 1,
            mtime: 1,
            jpeg,
            dur,
            fver,
            taken: None,
        };
        c.put_thumbs(&[
            row("/v/old.mov", None, Some(5), None),      // from before frame versions
            row("/v/nodur.MP4", None, None, None),       // old, length unknown too
            row("/v/v0.m4v", None, Some(5), Some(0)),    // a version without frames
            row("/v/done.mov", None, None, Some(2)),     // this version found no frame
            row("/v/hevc.mov", None, Some(5), Some(-2)), // HEVC decoder was missing
            row("/v/h264.mp4", None, None, Some(-1)),    // H.264 decoder was missing
            row("/v/ok.mov", Some(b"f"), Some(5), Some(2)),
            row("/v/broken.jpg", None, None, None), // a photo: never retried this way
        ]);
        let kept = |codes: &[i64]| {
            let mut k: Vec<_> = c.rows_for_dir_with(d, 2, codes).into_keys().collect();
            k.sort();
            k
        };
        assert_eq!(kept(&[]), ["/v/broken.jpg", "/v/done.mov", "/v/h264.mp4", "/v/hevc.mov", "/v/ok.mov"]);
        // HEVC Video Extensions installed: only the HEVC video is tried again.
        assert_eq!(kept(&[-2]), ["/v/broken.jpg", "/v/done.mov", "/v/h264.mp4", "/v/ok.mov"]);
        assert_eq!(kept(&[-1, -2]), ["/v/broken.jpg", "/v/done.mov", "/v/ok.mov"]);
        // A video stored again with a version keeps it, even without a duration.
        c.put_thumbs(&[row("/v/nodur.MP4", None, None, Some(2))]);
        assert!(kept(&[]).contains(&"/v/nodur.MP4".to_string()));
        // What the versions before this one could not decode is tried again now.
        c.put_thumbs(&[row("/v/before.mov", None, Some(5), Some(1))]);
        assert!(!c.rows_for_dir_with(d, crate::thumb::VIDEO_FRAME_VERSION, &[]).contains_key("/v/before.mov"));
        std::fs::remove_dir_all(dir).ok();
    }
}
