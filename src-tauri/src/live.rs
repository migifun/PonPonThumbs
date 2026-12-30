//! Which files belong to a photo: the video of a Live Photo, and the `.AAE` file in
//! which an iPhone keeps the edits made to it. They are moved and deleted together.
//!
//! The same name is not enough (a camera may number a photo and a film alike): both
//! must carry Apple's Live Photo identifier, and it must be the same one. If that
//! cannot be seen, only the file asked for is taken, and the other one is named in
//! `Unit::left` (also for a photo whose identifier was lost when it was edited).
//!
//! A RAW file of the same name (the camera saved both) is a photo of its own: never
//! taken along by itself, but named (`Unit::raws`), for the user to say.

use crate::fsmove::Fail;
use crate::listing::{image_kind, Kind};
use crate::reader::Source;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Photo,
    Video,
    /// `.AAE`
    Edits,
    /// a camera RAW file
    Raw,
}

#[derive(Debug, PartialEq)]
pub struct Unit {
    /// The photo first, if there is one.
    pub files: Vec<(PathBuf, Role)>,
    /// Same name, not taken along (not surely part of it).
    pub left: Vec<String>,
    /// RAW files of the same name as this photo, not taken along.
    pub raws: Vec<String>,
}

/// To compare names: "が" is one letter or two (か and the dots), whoever wrote it.
pub fn plain(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect::<String>().to_lowercase()
}
pub fn stem(name: &str) -> String {
    plain(name.rsplit_once('.').map_or(name, |x| x.0))
}

/// The files that go with `path` (which may be the photo or the video).
pub fn unit_of(path: &Path) -> Result<Unit, Fail> {
    let fail = |p: &Path, e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => Fail::Gone(p.to_path_buf()),
        _ => Fail::Io(p.to_path_buf(), e.to_string()),
    };
    let dir = path.parent().ok_or_else(|| Fail::Gone(path.to_path_buf()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (mut near, mut odd) = (Vec::new(), Vec::new());
    for e in std::fs::read_dir(dir).map_err(|e| fail(dir, e))? {
        let e = e.map_err(|e| fail(dir, e))?;
        let n = e.file_name().to_string_lossy().into_owned();
        if stem(&n) == stem(&name) && !n.starts_with('.') {
            // A folder or a link called like a video, edits or a RAW file goes with nothing.
            // (One called like a photo still makes it unclear whose the others are.)
            let photo = !n.to_lowercase().ends_with(".aae") && !matches!(image_kind(&n), Some(Kind::Video | Kind::Raw));
            let file = photo || n == name || e.file_type().map_or(true, |t| t.is_file());
            if file { &mut near } else { &mut odd }.push(n);
        }
    }
    near.sort();
    if !near.contains(&name) {
        // The drive writes it differently (accents, capitals) but finds it: the same
        // file, called as it was asked for.
        crate::fsmove::stamp(path)?;
        match near.iter_mut().find(|n| plain(n) == plain(&name)) {
            Some(n) => *n = name.clone(),
            None => near.push(name.clone()),
        }
    }
    let is_video = |n: &str| image_kind(n) == Some(Kind::Video);
    let is_raw = |n: &str| image_kind(n) == Some(Kind::Raw);
    let photos: Vec<&String> = near.iter().filter(|n| image_kind(n).is_some() && !is_video(n) && !is_raw(n)).collect();
    let videos: Vec<&String> = near.iter().filter(|n| is_video(n)).collect();
    let edits: Vec<&String> = near.iter().filter(|n| n.to_lowercase().ends_with(".aae")).collect();

    if is_raw(&name) {
        // (The edits are its own only if there is no other photo they could belong to.)
        let mut files = vec![(path.to_path_buf(), Role::Raw)];
        if let ([e], true) = (&edits[..], photos.is_empty() && videos.is_empty() && near.iter().filter(|n| is_raw(n)).count() == 1) {
            files.push((dir.join(e), Role::Edits));
        }
        let left = near.iter().filter(|n| !files.iter().any(|f| f.0 == dir.join(n))).chain(&odd).cloned().collect();
        return Ok(Unit { files, left, raws: vec![] });
    }
    let mut names: Vec<(String, Role)> = vec![(name.clone(), if is_video(&name) { Role::Video } else { Role::Photo })];
    // With two photos of the name (say a HEIC and a JPG made from it) it is not known
    // whose the others are.
    if let ([photo], [video]) = (&photos[..], &videos[..]) {
        if pair(&dir.join(photo), &dir.join(video)).map_err(|e| fail(&dir.join(video), e))? {
            names = vec![(photo.to_string(), Role::Photo), (video.to_string(), Role::Video)];
        }
    }
    let has_photo = names[0].1 == Role::Photo;
    if let ([e], true) = (&edits[..], (has_photo && photos.len() == 1) || (photos.is_empty() && videos.len() == 1)) {
        names.push((e.to_string(), Role::Edits));
    }
    let has_photo = names[0].1 == Role::Photo;
    // (A film of the same name says nothing about whose the RAW file is.)
    let (raws, mut left): (Vec<_>, Vec<_>) = near.iter().filter(|n| !names.iter().any(|x| x.0 == **n)).cloned().partition(|n| has_photo && is_raw(n));
    left.append(&mut odd);
    Ok(Unit { files: names.into_iter().map(|(n, r)| (dir.join(n), r)).collect(), left, raws })
}

/// Is this video the moving half of this photo?
fn pair(photo: &Path, video: &Path) -> io::Result<bool> {
    let open = |p: &Path| Source::open(p, Arc::new(AtomicBool::new(false)));
    let Some(v) = crate::video::live_id(&mut open(video)?)? else { return Ok(false) };
    let kind = image_kind(&photo.to_string_lossy()).unwrap_or(Kind::Other);
    Ok(photo_id(&mut open(photo)?, kind)?.is_some_and(|p| p.eq_ignore_ascii_case(&v)))
}

/// The identifier in Apple's part of the photo's EXIF data.
fn photo_id(src: &mut Source, kind: Kind) -> io::Result<Option<String>> {
    Ok(match kind {
        Kind::Heic => crate::heif::exif_item(&mut |o, n| src.read_range(o, n))?.flatten().and_then(|(d, at)| apple_id(&d[at..])),
        Kind::Jpeg => jpeg_tiff(src)?.and_then(|t| apple_id(&t)),
        _ => None,
    })
}

fn jpeg_tiff(src: &mut Source) -> io::Result<Option<Vec<u8>>> {
    let mut pos = 2u64;
    for _ in 0..64 {
        let h = src.read_range(pos, 10)?;
        if h.len() < 10 || h[0] != 0xFF || matches!(h[1], 0xDA | 0xD9) {
            return Ok(None);
        }
        let len = u16::from_be_bytes([h[2], h[3]]) as u64;
        if len < 2 {
            return Ok(None);
        }
        if h[1] == 0xE1 && &h[4..10] == b"Exif\0\0" && len > 8 {
            return src.read_range(pos + 10, (len - 8) as usize).map(Some);
        }
        pos += 2 + len;
    }
    Ok(None)
}

/// EXIF: IFD0 → Exif IFD → MakerNote ("Apple iOS", its own big-endian list) → 0x0011.
fn apple_id(t: &[u8]) -> Option<String> {
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    // (tag, count, value or offset) of an entry
    fn find(t: &[u8], ifd: usize, le: bool, tag: u16) -> Option<(usize, usize)> {
        let u16_ = |o: usize| t.get(o..o + 2).map(|b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
        let u32_ = |o: usize| {
            t.get(o..o.checked_add(4)?).map(|b| {
                let b = [b[0], b[1], b[2], b[3]];
                (if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }) as usize
            })
        };
        let n = u16_(ifd)? as usize;
        (0..n.min(512)).map(|k| ifd + 2 + k * 12).find(|&e| u16_(e) == Some(tag)).and_then(|e| Some((u32_(e + 4)?, u32_(e + 8)?)))
    }
    let at = t.get(4..8)?;
    let ifd0 = (if le { u32::from_le_bytes(at.try_into().ok()?) } else { u32::from_be_bytes(at.try_into().ok()?) }) as usize;
    let (_, exif) = find(t, ifd0, le, 0x8769)?;
    let (len, off) = find(t, exif, le, 0x927C)?;
    let note = t.get(off..off.checked_add(len)?.min(t.len()))?;
    if !note.starts_with(b"Apple iOS\0") {
        return None;
    }
    let (n, off) = find(note, 14, note.get(12..14)? == b"II", 0x0011)?;
    let id = String::from_utf8_lossy(note.get(off..off.checked_add(n)?)?).trim_matches(['\0', ' ']).to_string();
    (!id.is_empty()).then_some(id)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const ID: &str = "6F1E8F2C-0000-4000-8000-0123456789AB";

    fn bx(t: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(t);
        v.extend_from_slice(body);
        v
    }
    /// A MOV with (or without) the identifier, as an iPhone writes it.
    pub fn mov(id: Option<&str>) -> Vec<u8> {
        let mut out = bx(b"ftyp", b"qt  \0\0\0\0");
        let mut moov = Vec::new();
        if let Some(id) = id {
            let key = b"com.apple.quicktime.content.identifier";
            let keys = [&[0u8, 0, 0, 0, 0, 0, 0, 1][..], &((key.len() + 8) as u32).to_be_bytes(), b"mdta", key].concat();
            let data = bx(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0][..], id.as_bytes()].concat());
            let ilst = bx(&1u32.to_be_bytes(), &data);
            moov = bx(b"meta", &[bx(b"hdlr", &[0; 24]), bx(b"keys", &keys), bx(b"ilst", &ilst)].concat());
        }
        out.extend(bx(b"moov", &moov));
        out
    }
    /// A small JPEG whose MakerNote has the identifier.
    pub fn jpeg(id: Option<&str>) -> Vec<u8> {
        let e = |tag: u16, typ: u16, n: u32, v: u32| [&tag.to_be_bytes()[..], &typ.to_be_bytes(), &n.to_be_bytes(), &v.to_be_bytes()].concat();
        let mut t = b"MM\0*\0\0\0\x08".to_vec();
        t.extend([&[0, 1][..], &e(0x8769, 4, 1, 26), &[0; 4]].concat());
        if let Some(id) = id {
            let mut note = b"Apple iOS\0\0\x01MM".to_vec();
            note.extend([&[0, 1][..], &e(0x0011, 2, id.len() as u32 + 1, 32), &[0; 4], id.as_bytes(), &[0]].concat());
            t.extend([&[0, 1][..], &e(0x927C, 7, note.len() as u32, 44), &[0; 4], &note].concat());
        } else {
            t.extend([&[0, 1][..], &e(0xA002, 4, 1, 8), &[0; 4]].concat());
        }
        let mut img = Vec::new();
        image::RgbImage::from_pixel(32, 24, image::Rgb([90, 120, 30])).write_to(&mut std::io::Cursor::new(&mut img), image::ImageFormat::Jpeg).unwrap();
        [&[0xFF, 0xD8, 0xFF, 0xE1][..], &((t.len() + 8) as u16).to_be_bytes(), b"Exif\0\0", &t, &img[2..]].concat()
    }

    struct D(PathBuf);
    impl Drop for D {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    fn names(files: &[(&str, Vec<u8>)], of: &str) -> (Vec<String>, Vec<String>) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = D(std::env::temp_dir().join(format!("ppt-live-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))));
        std::fs::create_dir_all(&d.0).unwrap();
        for (n, b) in files {
            std::fs::write(d.0.join(n), b).unwrap();
        }
        let u = unit_of(&d.0.join(of)).unwrap();
        (u.files.iter().map(|f| f.0.file_name().unwrap().to_string_lossy().into_owned()).collect(), u.left)
    }

    #[test]
    fn a_live_photo_is_found_from_either_half() {
        let set = [("a.JPG", jpeg(Some(ID))), ("a.MOV", mov(Some(ID))), ("a.AAE", b"<x/>".to_vec()), ("ab.JPG", jpeg(None)), ("b.MOV", mov(Some(ID)))];
        let all = (vec!["a.JPG".to_string(), "a.MOV".into(), "a.AAE".into()], vec![]);
        assert_eq!(names(&set, "a.JPG"), all);
        assert_eq!(names(&set, "a.MOV"), all);
        assert_eq!(names(&set, "ab.JPG").0, ["ab.JPG"]);
    }

    /// One of the two has no identifier, so it is not known whether they belong
    /// together (a photo of another camera next to the video of someone's Live Photo).
    #[test]
    fn without_both_identifiers_they_are_not_a_pair() {
        // EXIF of another camera: "Canon", no part of Apple's.
        let tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x0f\0\x02\0\0\0\x06\0\0\0\x1a\0\0\0\0Canon\0";
        let canon = [&[0xFF, 0xD8, 0xFF, 0xE1][..], &((tiff.len() + 8) as u16).to_be_bytes(), b"Exif\0\0", tiff, &jpeg(None)[2..]].concat();
        for (photo, data) in [("a.JPG", canon), ("a.JPG", jpeg(None)), ("a.PNG", b"\x89PNG\r\n\x1a\n".to_vec()), ("a.HEIC", b"not a heic".to_vec())] {
            let set = [(photo, data), ("a.MOV", mov(Some(ID)))];
            assert_eq!(names(&set, photo), (vec![photo.into()], vec!["a.MOV".into()]));
            assert_eq!(names(&set, "a.MOV"), (vec!["a.MOV".into()], vec![photo.into()]));
        }
    }

    /// The same name with its accents written in two ways (a Mac and a PC did the copying).
    #[test]
    fn accents_written_differently_are_the_same_name() {
        let (nfc, nfd) = ("が.JPG", "か\u{3099}.MOV");
        let u = names(&[(nfc, jpeg(Some(ID))), (nfd, mov(Some(ID)))], nfc);
        assert_eq!((u.0.len(), u.1.len()), (2, 0), "{u:?}");
        let u = names(&[(nfc, jpeg(Some(ID))), (nfd, mov(None))], nfc);
        assert_eq!((u.0.len(), u.1.len()), (1, 1), "named as left behind: {u:?}");
        // The list has the other spelling than the drive: one photo, not two.
        #[cfg(target_os = "macos")]
        {
            let u = names(&[(nfc, jpeg(Some(ID))), (nfd, mov(Some(ID)))], "か\u{3099}.JPG");
            assert_eq!((u.0.len(), u.1.len()), (2, 0), "{u:?}");
            assert_eq!(u.0[0], "か\u{3099}.JPG", "as asked for");
        }
    }

    #[test]
    fn a_film_of_the_same_name_is_not_taken_along() {
        for set in [
            [("a.JPG", jpeg(None)), ("a.MOV", mov(None))],
            [("a.JPG", jpeg(Some(ID))), ("a.MOV", mov(None))],
            [("a.JPG", jpeg(Some(ID))), ("a.MOV", mov(Some("11111111-0000-4000-8000-0123456789AB")))],
        ] {
            assert_eq!(names(&set, "a.JPG"), (vec!["a.JPG".into()], vec!["a.MOV".into()]));
            assert_eq!(names(&set, "a.MOV"), (vec!["a.MOV".into()], vec!["a.JPG".into()]));
        }
        // Two photos of the name: whose video and edits they are is not known.
        let two = [("a.HEIC", b"x".to_vec()), ("a.JPG", jpeg(Some(ID))), ("a.MOV", mov(Some(ID))), ("a.AAE", b"x".to_vec())];
        assert_eq!(names(&two, "a.JPG"), (vec!["a.JPG".into()], vec!["a.AAE".into(), "a.HEIC".into(), "a.MOV".into()]));
    }

    /// A RAW file beside a photo is named, not taken; it does not come between the
    /// photo and its video either.
    #[test]
    fn raw_files_are_named_apart() {
        let d = D(std::env::temp_dir().join(format!("ppt-live-raw-{}", std::process::id())));
        std::fs::create_dir_all(&d.0).unwrap();
        for (n, b) in [("a.JPG", jpeg(Some(ID))), ("a.MOV", mov(Some(ID))), ("a.AAE", b"x".to_vec()), ("A.cr3", b"r".to_vec()), ("a.DNG", b"r".to_vec()), ("b.CR3", b"r".to_vec()), ("b.AAE", b"x".to_vec()), ("c.CR3", b"r".to_vec()), ("c.MOV", mov(None))] {
            std::fs::write(d.0.join(n), b).unwrap();
        }
        let of = |n: &str| {
            let u = unit_of(&d.0.join(n)).unwrap();
            (u.files.iter().map(|f| f.0.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), u.left, u.raws)
        };
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(of("a.JPG"), (v(&["a.JPG", "a.MOV", "a.AAE"]), vec![], v(&["A.cr3", "a.DNG"])));
        assert_eq!(of("a.MOV").2, v(&["A.cr3", "a.DNG"]), "asked for by the video");
        // The RAW file itself: alone.
        assert_eq!(of("a.DNG"), (v(&["a.DNG"]), v(&["A.cr3", "a.AAE", "a.JPG", "a.MOV"]), vec![]));
        assert_eq!(unit_of(&d.0.join("b.CR3")).unwrap().files.iter().map(|f| f.1).collect::<Vec<_>>(), [Role::Raw, Role::Edits]);
        assert_eq!(of("c.MOV"), (v(&["c.MOV"]), v(&["c.CR3"]), vec![]));
    }

    /// Real files, only read: PPT_LIVE is a folder to look through.
    #[test]
    fn real_pairs() {
        let Ok(dir) = std::env::var("PPT_LIVE") else { return };
        let (mut same, mut pairs, mut with_id) = (0, 0, 0);
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let n = p.to_string_lossy().into_owned();
            let Some(k) = image_kind(&n).filter(|k| *k != Kind::Video) else { continue };
            let Some(v) = ["MOV", "mov"].iter().map(|x| p.with_extension(x)).find(|v| v.exists()) else { continue };
            same += 1;
            with_id += photo_id(&mut Source::open(&p, Arc::new(AtomicBool::new(false))).unwrap(), k).unwrap().is_some() as u32;
            pairs += pair(&p, &v).unwrap() as u32;
            if same >= 40 {
                break;
            }
        }
        eprintln!("same name: {same}, photo has an id: {with_id}, pairs: {pairs}");
    }
}
