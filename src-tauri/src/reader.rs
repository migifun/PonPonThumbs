//! Read-only random access to a photo file, with a byte counter and cancellation.
//!
//! Over the network every read is expensive, so the thumbnail code asks for
//! exactly the byte ranges it needs. Reads are cached in fixed blocks so that
//! decoders asking for many tiny pieces (ImageIO does) cost one round trip per block.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const BLOCK: u64 = 16 * 1024;

pub struct Source {
    file: File,
    /// Size and modification time (ms) at open time.
    pub size: u64,
    pub mtime: i64,
    pub bytes_read: u64,
    blocks: HashMap<u64, Vec<u8>>,
    cancel: Arc<AtomicBool>,
    held: Option<Arc<Held>>,
}

/// The bytes read of one file so far, kept after the read (also one that was stopped),
/// so that the next picture of the same photo goes on from there (see `views`).
pub struct Held {
    pub size: u64,
    pub mtime: i64,
    /// where in the file they start, and the bytes, without gaps
    data: Mutex<(u64, Vec<u8>)>,
    /// what it takes at most when all is read
    want: AtomicU64,
}

impl Held {
    pub fn new(size: u64, mtime: i64) -> Self {
        Self { size, mtime, data: Default::default(), want: AtomicU64::new(size) }
    }
    pub fn len(&self) -> usize {
        self.data.lock().unwrap().1.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Bytes just read at `off`: kept if they follow what is there.
    pub(crate) fn add(&self, off: u64, bytes: &[u8]) {
        let (from, d) = &mut *self.data.lock().unwrap();
        let end = *from + d.len() as u64;
        if (*from..=end).contains(&off) && off + bytes.len() as u64 > end {
            d.extend_from_slice(&bytes[(end - off) as usize..]);
        }
    }
    /// What is there of the `len` bytes at `off`. Bytes of another part are let go.
    fn part(&self, off: u64, len: usize) -> Vec<u8> {
        self.want.store(len as u64, Ordering::Relaxed);
        let (from, d) = &mut *self.data.lock().unwrap();
        if *from != off {
            (*from, *d) = (off, Vec::new());
        }
        d[..d.len().min(len)].to_vec()
    }
    pub fn want(&self) -> u64 {
        self.want.load(Ordering::Relaxed)
    }
    /// Only a part of the file will be read, of about this size.
    pub fn expect(&self, len: u64) {
        self.want.store(len, Ordering::Relaxed);
    }
}

/// Largest file we will read whole to make a thumbnail. Bigger ones are skipped
/// (a 150 MB photo is already very unusual; this keeps memory use bounded).
pub const MAX_FULL_READ: u64 = 150 * 1024 * 1024;

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::FileTooLarge, "file too large for a thumbnail")
}

fn cancelled_err() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

#[cfg(unix)]
fn pread(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}
#[cfg(windows)]
fn pread(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}

impl Source {
    /// Opens the file read-only and takes its size and modification time from the
    /// open handle (`fstat`). On SMB the open reply already carries these, so this is
    /// how we learn them without the slow per-file listing pass.
    pub fn open(path: &Path, cancel: Arc<AtomicBool>) -> io::Result<Self> {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled_err());
        }
        simulate::stat_cost();
        let file = File::open(path)?; // read-only
        let md = file.metadata()?;
        let mtime = crate::listing::system_time_ms(md.modified());
        Ok(Self { file, size: md.len(), mtime, bytes_read: 0, blocks: HashMap::new(), cancel, held: None })
    }

    /// `read_all` starts with what `held` has, and leaves there what it reads. Only for
    /// the same version of the file.
    pub fn hold(&mut self, held: Arc<Held>) {
        if (held.size, held.mtime) == (self.size, self.mtime) {
            self.held = Some(held);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Reads `buf.len()` bytes at `off` directly (not cached). Returns how many were read.
    fn raw_read(&mut self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if self.is_cancelled() {
            return Err(cancelled_err());
        }
        simulate::delay(buf.len().min(self.size.saturating_sub(off) as usize));
        let mut done = 0;
        while done < buf.len() {
            let n = pread(&self.file, &mut buf[done..], off + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        self.bytes_read += done as u64;
        Ok(done)
    }

    /// Reads a range. Blocks already fetched are reused; missing neighbouring blocks
    /// are fetched with a single read.
    /// Never reads past the size seen at open, so a bogus offset/length inside a
    /// broken file can't make us allocate or fetch more than the file itself.
    pub fn read_range(&mut self, off: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = off.saturating_add(len as u64).min(self.size);
        if off >= end {
            return Ok(Vec::new());
        }
        let first = off / BLOCK;
        let last = (end.saturating_sub(1)) / BLOCK;
        // Fetch runs of missing blocks in one go.
        let mut b = first;
        while b <= last {
            if self.blocks.contains_key(&b) {
                b += 1;
                continue;
            }
            let mut e = b;
            while e < last && !self.blocks.contains_key(&(e + 1)) {
                e += 1;
            }
            let start = b * BLOCK;
            let mut buf = vec![0u8; ((e - b + 1) * BLOCK) as usize];
            let n = self.raw_read(start, &mut buf)?;
            buf.truncate(n);
            for (i, chunk) in buf.chunks(BLOCK as usize).enumerate() {
                self.blocks.insert(b + i as u64, chunk.to_vec());
            }
            // Mark blocks past EOF as empty so we don't retry them.
            for k in (b + (n as u64).div_ceil(BLOCK))..=e {
                self.blocks.entry(k).or_default();
            }
            b = e + 1;
        }
        let mut out = Vec::with_capacity((end - off) as usize);
        let mut pos = off;
        while pos < end {
            let blk = pos / BLOCK;
            let data = &self.blocks[&blk];
            let in_off = (pos - blk * BLOCK) as usize;
            if in_off >= data.len() {
                break; // EOF
            }
            let take = (data.len() - in_off).min((end - pos) as usize);
            out.extend_from_slice(&data[in_off..in_off + take]);
            pos += take as u64;
        }
        Ok(out)
    }

    /// Reads a large part of the file (a picture embedded in a RAW file) in chunks,
    /// checking for cancellation between them. Fewer bytes if the file ends before.
    pub fn read_part(&mut self, off: u64, len: usize) -> io::Result<Vec<u8>> {
        const CHUNK: usize = 1024 * 1024;
        let len = len.min(self.size.saturating_sub(off) as usize);
        let mut out = self.held.as_ref().map(|h| h.part(off, len)).unwrap_or_default();
        while out.len() < len {
            let at = out.len();
            out.resize((at + CHUNK).min(len), 0);
            let n = self.raw_read(off + at as u64, &mut out[at..])?;
            out.truncate(at + n);
            if n == 0 {
                break;
            }
            if let Some(h) = &self.held {
                h.add(off + at as u64, &out[at..]);
            }
        }
        Ok(out)
    }

    /// Reads the whole file in large chunks, checking for cancellation between chunks.
    /// Gives up (`FileTooLarge`) past `MAX_FULL_READ`, even if the file grew since opening.
    pub fn read_all(&mut self) -> io::Result<Vec<u8>> {
        const CHUNK: usize = 1024 * 1024;
        if self.size > MAX_FULL_READ {
            return Err(too_large());
        }
        let mut out = vec![0u8; self.size as usize];
        let mut off = 0usize;
        if let Some(h) = &self.held {
            let d = h.part(0, out.len());
            off = d.len();
            out[..off].copy_from_slice(&d);
            if off == out.len() {
                return Ok(out); // (all of it: nothing to ask the drive for)
            }
        }
        while off < out.len() {
            let end = (off + CHUNK).min(out.len());
            let n = self.raw_read(off as u64, &mut out[off..end])?;
            if n == 0 {
                out.truncate(off);
                break;
            }
            if let Some(h) = &self.held {
                h.add(off as u64, &out[off..off + n]);
            }
            off += n;
        }
        // The file may have grown since open; pick up anything appended.
        loop {
            let mut tail = vec![0u8; 256 * 1024];
            let n = self.raw_read(off as u64, &mut tail)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&tail[..n]);
            off += n;
            if off as u64 > MAX_FULL_READ {
                return Err(too_large());
            }
        }
        self.size = out.len() as u64;
        Ok(out)
    }
}

/// Test aid: `PV_SIMULATE_NET=<MB/s>,<latency ms>` makes local reads behave like a slow
/// shared network link (one link shared by all reader threads). Off unless set.
pub mod simulate {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    fn config() -> Option<(f64, Duration)> {
        static C: OnceLock<Option<(f64, Duration)>> = OnceLock::new();
        *C.get_or_init(|| {
            let v = std::env::var("PV_SIMULATE_NET").ok()?;
            let (bw, lat) = v.split_once(',')?;
            Some((bw.parse::<f64>().ok()? * 1e6, Duration::from_millis(lat.parse().ok()?)))
        })
    }

    pub fn enabled() -> bool {
        config().is_some()
    }

    thread_local! {
        static STAT_MS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    }

    /// Tests: per-file metadata cost for the current thread (overrides the env var).
    pub fn set_stat_ms_for_thread(ms: Option<u64>) {
        STAT_MS.with(|c| c.set(ms));
    }

    fn stat_ms() -> u64 {
        if let Some(ms) = STAT_MS.with(|c| c.get()) {
            return ms;
        }
        static ENV: OnceLock<u64> = OnceLock::new();
        *ENV.get_or_init(|| std::env::var("PV_SIMULATE_STAT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// Simulates a server that has to look up each file's metadata on a cold disk
    /// (`PV_SIMULATE_STAT_MS`, measured ~40 ms on a router-attached HDD).
    pub fn stat_cost() {
        let ms = stat_ms();
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }

    pub fn delay(bytes: usize) {
        let Some((bw, lat)) = config() else { return };
        static LINK: Mutex<Option<Instant>> = Mutex::new(None);
        let transfer = Duration::from_secs_f64(bytes as f64 / bw);
        let done = {
            let mut busy = LINK.lock().unwrap();
            let start = busy.map_or(Instant::now(), |b| b.max(Instant::now()));
            let end = start + transfer;
            *busy = Some(end);
            end + lat
        };
        let now = Instant::now();
        if done > now {
            std::thread::sleep(done - now);
        }
    }
}
