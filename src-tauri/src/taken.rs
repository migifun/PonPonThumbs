//! When a photo or video was taken, from the file's own record.
//!
//! Stored in the cache as text, in one of three forms:
//! - `"YYYY-MM-DD HH:MM:SS"`: the wall-clock time where it was taken (EXIF
//!   DateTimeOriginal, Apple's QuickTime creation date). Shown as is: a photo taken
//!   at 9:00 in Paris says 9:00 on a computer in Tokyo too, like on the camera.
//! - `"@<seconds since 1970, UTC>"`: an instant without the local time (the
//!   `mvhd` time of most videos). Shown in this computer's time zone.
//! - `""`: the file was looked at and records no time (the UI then shows the
//!   file's date, marked as such). A missing value (`NULL`) means "not looked yet".

/// Seconds between 1904-01-01 (QuickTime's epoch) and 1970-01-01.
const QT_EPOCH: u64 = 2_082_844_800;

/// Later years are taken as a broken clock.
const MAX_YEAR: u32 = 2100;

fn days_in(y: u32, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn digits(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

/// `YYYY?MM?DD?HH?MM?SS` (any separators) → normalised wall-clock text, if plausible.
fn wall_clock(s: &[u8]) -> Option<String> {
    if s.len() < 19 {
        return None;
    }
    let y = digits(&s[0..4])?;
    let mo = digits(&s[5..7])?;
    let d = digits(&s[8..10])?;
    let h = digits(&s[11..13])?;
    let mi = digits(&s[14..16])?;
    let se = digits(&s[17..19])?;
    // "0000:00:00 00:00:00" and other placeholders some cameras write, and days
    // no calendar has (31 February).
    if !(1900..=MAX_YEAR).contains(&y) || !(1..=12).contains(&mo) || d < 1 || d > days_in(y, mo) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    Some(format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{se:02}"))
}

/// EXIF ASCII date (`"2024:08:01 12:34:56\0"`).
pub fn exif(raw: &[u8]) -> Option<String> {
    let raw = raw.split(|&b| b == 0).next()?;
    wall_clock(raw.trim_ascii())
}

/// ISO 8601 text as in QuickTime metadata. With a UTC offset or none:
/// the wall-clock part (`2024-08-01T12:34:56+0900` → `2024-08-01 12:34:56`).
/// Ending in `Z` (UTC, Android's `©day`): an instant.
pub fn iso(text: &str) -> Option<String> {
    let t = text.trim();
    let wall = wall_clock(t.as_bytes())?;
    if t.ends_with('Z') {
        return utc_of(&wall).map(|s| format!("@{s}"));
    }
    Some(wall)
}

/// QuickTime `mvhd` creation time (seconds since 1904, UTC). 0 and other
/// implausible values (before 2000, e.g. a camera without a clock) are no record.
pub fn quicktime_secs(secs: u64) -> Option<String> {
    let unix = secs.checked_sub(QT_EPOCH)?;
    // 2000-01-01 .. 2101-01-01
    (946_684_800..4_133_980_800).contains(&unix).then(|| format!("@{unix}"))
}

/// Seconds since 1970 of a normalised wall-clock text read as UTC.
fn utc_of(wall: &str) -> Option<i64> {
    let b = wall.as_bytes();
    let (y, m, d) = (digits(&b[0..4])? as i64, digits(&b[5..7])? as i64, digits(&b[8..10])? as i64);
    let (h, mi, s) = (digits(&b[11..13])? as i64, digits(&b[14..16])? as i64, digits(&b[17..19])? as i64);
    // Days from civil (Howard Hinnant's algorithm).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_dates() {
        assert_eq!(exif(b"2024:08:01 12:34:56\0").as_deref(), Some("2024-08-01 12:34:56"));
        assert_eq!(exif(b"2024:08:01 12:34:56").as_deref(), Some("2024-08-01 12:34:56"));
        assert_eq!(exif(b"0000:00:00 00:00:00\0"), None);
        assert_eq!(exif(b"    :  :     :  :  \0"), None);
        assert_eq!(exif(b"2024:13:01 12:34:56\0"), None);
        assert_eq!(exif(b"2024:08:01"), None);
        // Days and years no clock should give.
        assert_eq!(exif(b"2024:02:31 12:00:00\0"), None);
        assert_eq!(exif(b"2023:02:29 12:00:00\0"), None);
        assert_eq!(exif(b"2024:02:29 12:00:00\0").as_deref(), Some("2024-02-29 12:00:00"));
        assert_eq!(exif(b"2024:04:31 12:00:00\0"), None);
        assert_eq!(exif(b"2199:08:01 12:00:00\0"), None);
        assert_eq!(iso("2199-08-01T12:00:00Z"), None);
        assert_eq!(exif(b""), None);
    }

    #[test]
    fn quicktime_dates() {
        // Apple: local wall clock with its offset → the wall clock.
        assert_eq!(iso("2024-08-01T12:34:56+0900").as_deref(), Some("2024-08-01 12:34:56"));
        assert_eq!(iso("2024-08-01T12:34:56-07:00").as_deref(), Some("2024-08-01 12:34:56"));
        // UTC → an instant (2024-08-01 03:34:56 UTC).
        assert_eq!(iso("2024-08-01T03:34:56.000Z").as_deref(), Some("@1722483296"));
        assert_eq!(iso("garbage"), None);
        // mvhd: seconds since 1904.
        assert_eq!(quicktime_secs(1722483296 + QT_EPOCH).as_deref(), Some("@1722483296"));
        assert_eq!(quicktime_secs(0), None);
        assert_eq!(quicktime_secs(QT_EPOCH + 100), None, "1970: a camera without a clock");
    }

    #[test]
    fn utc_conversion() {
        assert_eq!(utc_of("1970-01-01 00:00:00"), Some(0));
        assert_eq!(utc_of("2000-03-01 00:00:00"), Some(951_868_800));
        assert_eq!(utc_of("2024-02-29 23:59:59"), Some(1_709_251_199));
    }
}
