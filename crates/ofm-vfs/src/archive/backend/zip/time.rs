//! Modification times of zip entries.
//!
//! A zip entry carries its time up to three times, and only the extra fields say what they mean:
//!
//! | stored as | resolution | meaning |
//! |---|---|---|
//! | DOS date + time (every entry) | 2 s | wall clock of the machine that wrote the entry |
//! | `0x5455` "UT" extended timestamp | 1 s | UTC |
//! | `0x000a` NTFS | 100 ns | UTC |
//!
//! The extra fields name an instant, so they win (NTFS first: it keeps the fraction of a second).
//! Without them the DOS time is read in the local zone, as every other unzip program does; that
//! is exact only for archives written in the same zone.

use std::fs::File;
use std::os::unix::fs::FileExt;

use chrono::{
    Duration, FixedOffset, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Offset,
    TimeZone,
};
use zip::DateTime;

use super::super::filetime_to_unix_ns;

/// Extra-field id of the "UT" extended timestamp.
const EXTENDED_TIMESTAMP: u16 = 0x5455;
/// Extra-field id of the NTFS timestamps block.
const NTFS: u16 = 0x000a;
/// Hours to step back to find the offset before a gap. Clocks move forward by an hour or two
/// (once, on Kiribati and Samoa, by a whole day).
const MAX_GAP_HOURS: i64 = 48;

/// Size of the fixed part of a central-directory header, and its signature.
const CENTRAL_HEADER_LEN: usize = 46;
const CENTRAL_HEADER_SIGNATURE: &[u8] = b"PK\x01\x02";

/// Modification time of an entry in ns since the unix epoch, from the extra data and the DOS
/// date/time of its central-directory header; `None` when it has no usable time.
pub(super) fn entry_mtime_ns(extra: &[u8], dos: Option<DateTime>) -> Option<i128> {
    extra_mtime_ns(extra).or_else(|| dos.and_then(dos_local_to_ns))
}

/// The raw extra data of the central-directory header at `offset`; empty if it cannot be read.
///
/// The `zip` crate does not hand this out without opening the entry. Positional reads leave the
/// cursor shared with the crate's reader alone.
pub(super) fn central_extra(file: &File, offset: u64) -> Vec<u8> {
    let mut header = [0u8; CENTRAL_HEADER_LEN];
    if file.read_exact_at(&mut header, offset).is_err()
        || !header.starts_with(CENTRAL_HEADER_SIGNATURE)
    {
        return Vec::new();
    }
    let name_len = u64::from(u16::from_le_bytes([header[28], header[29]]));
    let extra_len = usize::from(u16::from_le_bytes([header[30], header[31]]));
    let mut extra = vec![0; extra_len];
    let start = offset.saturating_add(CENTRAL_HEADER_LEN as u64 + name_len);
    if file.read_exact_at(&mut extra, start).is_err() {
        return Vec::new();
    }
    extra
}

/// UTC modification time in the extra fields of one entry header.
fn extra_mtime_ns(extra: &[u8]) -> Option<i128> {
    let (mut ut, mut ntfs) = (None, None);
    let mut rest = extra;
    while rest.len() >= 4 {
        let id = u16::from_le_bytes([rest[0], rest[1]]);
        let len = usize::from(u16::from_le_bytes([rest[2], rest[3]]));
        // A field that runs past the end of the extra data: keep what was found so far.
        let Some((body, tail)) = rest.get(4..).and_then(|r| r.split_at_checked(len)) else {
            break;
        };
        rest = tail;
        match id {
            EXTENDED_TIMESTAMP => ut = ut.or_else(|| extended_mtime_ns(body)),
            NTFS => ntfs = ntfs.or_else(|| ntfs_mtime_ns(body)),
            _ => {}
        }
    }
    ntfs.or(ut)
}

/// Body of a `0x5455` field: flag byte (bit 0 = mtime is present), then the announced times, each
/// u32 unix seconds.
fn extended_mtime_ns(body: &[u8]) -> Option<i128> {
    let (&flags, times) = body.split_first()?;
    if flags & 1 == 0 {
        return None;
    }
    let secs = times.get(..4)?.try_into().ok()?;
    Some(i128::from(u32::from_le_bytes(secs)) * 1_000_000_000)
}

/// Body of a `0x000a` field: 4 reserved bytes, then blocks of (tag u16, size u16, data). Block tag
/// 1 holds mtime, atime and ctime as Windows file times. A zero time means "none".
fn ntfs_mtime_ns(body: &[u8]) -> Option<i128> {
    let mut rest = body.get(4..)?;
    while rest.len() >= 4 {
        let tag = u16::from_le_bytes([rest[0], rest[1]]);
        let len = usize::from(u16::from_le_bytes([rest[2], rest[3]]));
        let Some((data, tail)) = rest.get(4..).and_then(|r| r.split_at_checked(len)) else {
            break;
        };
        rest = tail;
        if tag == 1
            && let Some(ft) = data.get(..8)
            && ft != [0; 8]
        {
            let ft = u64::from_le_bytes(ft.try_into().ok()?);
            return Some(filetime_to_unix_ns(ft));
        }
    }
    None
}

/// DOS date/time of an entry, read as a wall clock in the local zone.
fn dos_local_to_ns(dt: DateTime) -> Option<i128> {
    wall_to_ns(&Local, dos_wall_time(dt)?)
}

/// The wall-clock time of a DOS date/time (2 s resolution). `None` for a day that does not exist
/// (the `zip` crate does not even hand such a value out).
fn dos_wall_time(dt: DateTime) -> Option<NaiveDateTime> {
    let date = NaiveDate::from_ymd_opt(dt.year().into(), dt.month().into(), dt.day().into())?;
    let time = NaiveTime::from_hms_opt(dt.hour().into(), dt.minute().into(), dt.second().into())?;
    Some(date.and_time(time))
}

/// The instant of wall-clock time `wall` in `tz`, in ns since the unix epoch.
///
/// A wall time that exists twice (clocks went back) is the earlier one. A wall time that was
/// skipped (clocks went forward) gets the offset from before the transition, so it lands after
/// the gap; `mktime` does the same. Nothing fails unless the zone has no offset near that time.
fn wall_to_ns<Tz: TimeZone>(tz: &Tz, wall: NaiveDateTime) -> Option<i128> {
    let utc = match tz.from_local_datetime(&wall) {
        LocalResult::Single(dt) => dt.naive_utc(),
        // chrono does not promise which of the two comes first (`Local` gives the later one
        // first for some zones).
        LocalResult::Ambiguous(a, b) => a.naive_utc().min(b.naive_utc()),
        LocalResult::None => wall - offset_before_gap(tz, wall)?,
    };
    Some(i128::from(utc.and_utc().timestamp_nanos_opt()?))
}

/// The UTC offset in effect just before the gap that skipped `wall`.
fn offset_before_gap<Tz: TimeZone>(tz: &Tz, wall: NaiveDateTime) -> Option<FixedOffset> {
    (1..=MAX_GAP_HOURS).find_map(|hours| {
        let before = wall - Duration::hours(hours);
        match tz.offset_from_local_datetime(&before) {
            LocalResult::Single(offset) | LocalResult::Ambiguous(offset, _) => Some(offset.fix()),
            LocalResult::None => None,
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn le16(v: u16) -> [u8; 2] {
        v.to_le_bytes()
    }

    fn field(id: u16, body: &[u8]) -> Vec<u8> {
        let mut out = le16(id).to_vec();
        out.extend(le16(body.len() as u16));
        out.extend_from_slice(body);
        out
    }

    fn ns(secs: i128) -> i128 {
        secs * 1_000_000_000
    }

    fn wall(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn extended_timestamp_is_unix_seconds() {
        // flags = mtime only, 2023-11-14T22:13:20Z.
        let ut = field(0x5455, &[1, 0, 0, 0, 1]);
        assert_eq!(extra_mtime_ns(&ut), Some(ns(0x0100_0000)));
        // flags = mtime + atime + ctime (5 + 4 + 4 bytes): the mtime comes first.
        let full = field(0x5455, &[7, 10, 0, 0, 0, 11, 0, 0, 0, 12, 0, 0, 0]);
        assert_eq!(extra_mtime_ns(&full), Some(ns(10)));
        // mtime not announced: the field says nothing about it.
        let atime_only = field(0x5455, &[6, 10, 0, 0, 0, 11, 0, 0, 0]);
        assert_eq!(extra_mtime_ns(&atime_only), None);
        assert_eq!(extra_mtime_ns(&field(0x5455, &[1])), None);
    }

    #[test]
    fn ntfs_block_is_a_windows_file_time() {
        // reserved, tag 1, size 24, mtime = 2023-01-01T00:00:00Z, then atime and ctime.
        let mut body = Vec::new();
        body.extend([0u8; 4]);
        body.extend(le16(1));
        body.extend(le16(24));
        body.extend(133_170_048_000_000_010u64.to_le_bytes());
        body.extend(133_170_048_000_000_020u64.to_le_bytes());
        body.extend(133_170_048_000_000_030u64.to_le_bytes());
        assert_eq!(
            extra_mtime_ns(&field(0x000a, &body)),
            Some(ns(1_672_531_200) + 1_000)
        );
        // A block of another kind (or a zero time = none) before the timestamps.
        let mut other = Vec::new();
        other.extend([0u8; 4]);
        other.extend(le16(2));
        other.extend(le16(8));
        other.extend([7u8; 8]);
        other.extend(le16(1));
        other.extend(le16(24));
        other.extend(0u64.to_le_bytes());
        other.extend([0u8; 16]);
        assert_eq!(extra_mtime_ns(&field(0x000a, &other)), None);
        assert_eq!(extra_mtime_ns(&field(0x000a, &[0; 3])), None);
    }

    #[test]
    fn extra_fields_are_walked_and_the_finer_one_wins() {
        // 0x7875 (Unix uid/gid) first: the timestamps are still found.
        let mut extra = field(0x7875, &[1, 4, 0xe8, 3, 0, 0, 4, 0xe8, 3, 0, 0]);
        extra.extend(field(0x5455, &[1, 10, 0, 0, 0]));
        assert_eq!(extra_mtime_ns(&extra), Some(ns(10)));
        extra.extend(field(0x5455, &[1, 11, 0, 0, 0]));
        assert_eq!(extra_mtime_ns(&extra), Some(ns(10)), "first sound value");
        // A truncated tail does not lose what came before it.
        let mut cut = field(0x5455, &[1, 10, 0, 0, 0]);
        cut.extend(le16(0x000a));
        cut.extend(le16(40));
        cut.extend([0u8; 10]);
        assert_eq!(extra_mtime_ns(&cut), Some(ns(10)));
    }

    #[test]
    fn no_extra_data_or_damaged_extra_data_is_not_a_time() {
        assert_eq!(extra_mtime_ns(&[]), None);
        assert_eq!(extra_mtime_ns(&[0x55]), None);
        assert_eq!(extra_mtime_ns(&[0x55, 0x54]), None);
        assert_eq!(extra_mtime_ns(&[0x55, 0x54, 9]), None);
        // Every prefix of a field with a plausible id.
        let whole = field(0x5455, &[1, 10, 0, 0, 0]);
        for n in 0..whole.len() {
            assert_eq!(extra_mtime_ns(&whole[..n]), None, "prefix of {n} bytes");
        }
        // A zero-length field would make the walk loop forever if it did not advance.
        let mut zero = field(0x5455, &[]);
        zero.extend(field(0x5455, &[1, 3, 0, 0, 0]));
        assert_eq!(extra_mtime_ns(&zero), Some(ns(3)));
    }

    fn dos(y: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> DateTime {
        DateTime::from_date_and_time(y, month, day, hour, minute, second).unwrap()
    }

    #[test]
    fn dos_time_is_a_wall_clock_in_the_given_zone() {
        let dt = dos(2024, 5, 6, 7, 8, 10);
        assert_eq!(
            dos_wall_time(dt),
            Some(wall("2024-05-06 07:08:10")),
            "read as is, not as UTC shifted by some zone"
        );
        assert_eq!(
            wall_to_ns(&Utc, dos_wall_time(dt).unwrap()),
            Some(ns(1_714_979_290))
        );
        let east = FixedOffset::east_opt(3_600).unwrap();
        assert_eq!(
            wall_to_ns(&east, dos_wall_time(dt).unwrap()),
            Some(ns(1_714_975_690))
        );
        let west = FixedOffset::west_opt(5 * 3_600 + 30 * 60).unwrap();
        assert_eq!(
            wall_to_ns(&west, dos_wall_time(dt).unwrap()),
            Some(ns(1_714_999_090))
        );
    }

    #[test]
    fn fixed_zones_never_hit_a_gap_or_an_ambiguity() {
        for offset in [-3_600 * 12, 0, 1_980, 3_600 * 14] {
            let tz = FixedOffset::east_opt(offset).unwrap();
            let w = wall("2024-03-31 02:30:00");
            let expected = ns(i128::from(w.and_utc().timestamp()) - i128::from(offset));
            assert_eq!(wall_to_ns(&tz, w), Some(expected));
        }
    }
}
