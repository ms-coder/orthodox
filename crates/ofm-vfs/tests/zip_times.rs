//! Modification times of zip entries (F26): UTC extra fields first, else the DOS date/time as a
//! wall clock in the local zone.
//!
//! The zone is a property of the process, so the zone-dependent checks run in a child process
//! with its own `TZ`. The zones are POSIX rules, which need no zone database.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use ofm_core::CancelToken;
use ofm_vfs::archive::{ArchiveError, ArchiveLimits, PasswordSource, open_archive};
use proptest::prelude::*;

struct Entry {
    name: &'static str,
    /// (year, month, day, hour, minute, second)
    dos: (u16, u16, u16, u16, u16, u16),
    extra: Vec<u8>,
}

fn entry(name: &'static str, dos: (u16, u16, u16, u16, u16, u16), extra: Vec<u8>) -> Entry {
    Entry { name, dos, extra }
}

fn field(id: u16, body: &[u8]) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.extend((body.len() as u16).to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// "UT" field as it appears in a central directory: flags and the mtime.
fn ut(secs: u32) -> Vec<u8> {
    let mut body = vec![3];
    body.extend(secs.to_le_bytes());
    field(0x5455, &body)
}

fn ntfs(unix_secs: u64) -> Vec<u8> {
    let ft = (unix_secs + 11_644_473_600) * 10_000_000;
    let mut body = vec![0, 0, 0, 0, 1, 0, 24, 0];
    for _ in 0..3 {
        body.extend(ft.to_le_bytes());
    }
    field(0x000a, &body)
}

/// A zip of empty stored files, written byte by byte so that the extra data is exactly as given.
fn zip_bytes(entries: &[Entry]) -> Vec<u8> {
    let le16 = |out: &mut Vec<u8>, v: u16| out.extend(v.to_le_bytes());
    let le32 = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let (mut data, mut central) = (Vec::new(), Vec::new());
    for e in entries {
        let (y, mo, d, h, mi, s) = e.dos;
        let date = ((y - 1980) << 9) | (mo << 5) | d;
        let time = (h << 11) | (mi << 5) | (s / 2);
        let offset = data.len() as u32;

        le32(&mut data, 0x0403_4b50);
        for v in [20, 0, 0, time, date] {
            le16(&mut data, v);
        }
        for _ in 0..3 {
            le32(&mut data, 0); // crc, sizes
        }
        le16(&mut data, e.name.len() as u16);
        le16(&mut data, 0);
        data.extend(e.name.as_bytes());

        le32(&mut central, 0x0201_4b50);
        for v in [0x031e, 20, 0, 0, time, date] {
            le16(&mut central, v);
        }
        for _ in 0..3 {
            le32(&mut central, 0);
        }
        for v in [e.name.len() as u16, e.extra.len() as u16, 0, 0, 0] {
            le16(&mut central, v);
        }
        le32(&mut central, 0o100_644 << 16);
        le32(&mut central, offset);
        central.extend(e.name.as_bytes());
        central.extend(&e.extra);
    }
    let (start, size, count) = (data.len() as u32, central.len() as u32, entries.len());
    data.extend(central);
    le32(&mut data, 0x0605_4b50);
    for v in [0, 0, count as u16, count as u16] {
        le16(&mut data, v);
    }
    le32(&mut data, size);
    le32(&mut data, start);
    le16(&mut data, 0);
    data
}

/// Listed modification times (seconds) of `names` in the archive `bytes`.
fn listed(bytes: &[u8], names: &[&str]) -> Result<Vec<i128>, ArchiveError> {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("t.zip");
    std::fs::write(&path, bytes).unwrap();
    let passwords = PasswordSource::none();
    let reader = open_archive(
        &path,
        &passwords,
        &ArchiveLimits::default(),
        &CancelToken::new(),
    )?;
    Ok(names
        .iter()
        .map(|n| {
            let ns = reader.index().lookup(Path::new(n)).unwrap().mtime_ns;
            assert_eq!(ns % 1_000_000_000, 0, "{n}");
            ns / 1_000_000_000
        })
        .collect())
}

/// 2024-01-15T10:40:00Z.
const T1040Z: i128 = 1_705_315_200;
const WINTER_1140: (u16, u16, u16, u16, u16, u16) = (2024, 1, 15, 11, 40, 0);
/// A DOS time that no extra field below agrees with.
const OTHER: (u16, u16, u16, u16, u16, u16) = (2001, 2, 3, 4, 5, 6);

#[test]
fn utc_extra_fields_win_over_the_dos_time() {
    let secs = T1040Z as u32;
    let mut both = ut(1_000);
    both.extend(ntfs(T1040Z as u64));
    let zip = zip_bytes(&[
        entry("ut", OTHER, ut(secs)),
        entry("ntfs", OTHER, ntfs(T1040Z as u64)),
        entry("both", OTHER, both),
    ]);
    let times = listed(&zip, &["ut", "ntfs", "both"]).unwrap();
    assert_eq!(times, [T1040Z; 3]);
    // Data in front of the archive (self-extracting zip) moves every header.
    let mut prefixed = b"PK\x03\x04 not really".to_vec();
    prefixed.resize(1000, b'x');
    prefixed.extend(&zip);
    assert_eq!(listed(&prefixed, &["ut"]).unwrap(), [T1040Z]);
}

#[test]
fn an_impossible_dos_date_is_an_unknown_time() {
    let zip = zip_bytes(&[
        entry("april31", (2024, 4, 31, 12, 0, 0), Vec::new()),
        entry("month0", (2024, 0, 1, 12, 0, 0), Vec::new()),
        entry("hour31", (2024, 1, 1, 31, 0, 0), Vec::new()),
    ]);
    let times = listed(&zip, &["april31", "month0", "hour31"]).unwrap();
    assert_eq!(times, [0; 3]);
}

/// Runs the ignored test `child` of this file with the zone `tz`.
fn in_zone(tz: &str, child: &str) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", child, "--ignored", "--test-threads=1"])
        .env("TZ", tz)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{tz}: {stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn dos_time_is_read_in_the_local_zone() {
    in_zone("CET-1CEST,M3.5.0,M10.5.0/3", "child_central_europe");
    in_zone("EST5", "child_five_hours_west");
}

#[test]
#[ignore = "needs TZ: run by dos_time_is_read_in_the_local_zone"]
fn child_central_europe() {
    let zip = zip_bytes(&[
        entry("dos", WINTER_1140, Vec::new()),
        entry("ut", WINTER_1140, ut(T1040Z as u32)),
        entry("summer", (2024, 7, 15, 12, 40, 0), Vec::new()),
        // Clocks jump from 02:00 to 03:00: 02:30 does not exist.
        entry("gap", (2024, 3, 31, 2, 30, 0), Vec::new()),
        // Clocks go back from 03:00 to 02:00: 02:30 happens twice.
        entry("twice", (2024, 10, 27, 2, 30, 0), Vec::new()),
    ]);
    let times = listed(&zip, &["dos", "ut", "summer", "gap", "twice"]).unwrap();
    assert_eq!(
        times,
        [
            T1040Z,
            T1040Z,
            1_721_040_000, // 2024-07-15T10:40:00Z
            1_711_848_600, // 2024-03-31T01:30:00Z
            1_729_989_000, // 2024-10-27T00:30:00Z
        ]
    );
}

#[test]
#[ignore = "needs TZ: run by dos_time_is_read_in_the_local_zone"]
fn child_five_hours_west() {
    let zip = zip_bytes(&[
        entry("dos", WINTER_1140, Vec::new()),
        entry("ut", WINTER_1140, ut(T1040Z as u32)),
    ]);
    let times = listed(&zip, &["dos", "ut"]).unwrap();
    // 11:40 at UTC-5 is 16:40Z; the UTC field does not move.
    assert_eq!(times, [T1040Z + 6 * 3_600, T1040Z]);
}

proptest! {
    /// Any extra data gives a listing or a typed error, never a panic.
    #[test]
    fn arbitrary_extra_data_does_not_panic(
        id in prop_oneof![Just(0x5455u16), Just(0x000a), any::<u16>()],
        len in 0u16..48,
        body in proptest::collection::vec(any::<u8>(), 0..48),
    ) {
        let mut extra = id.to_le_bytes().to_vec();
        extra.extend(len.to_le_bytes());
        extra.extend(body);
        match listed(&zip_bytes(&[entry("f", WINTER_1140, extra)]), &["f"]) {
            Ok(_) => {}
            Err(e) => prop_assert!(!format!("{e:?}").contains("panic"), "{e:?}"),
        }
    }
}
