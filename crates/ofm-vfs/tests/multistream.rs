//! tar archives compressed as several streams or frames (`pbzip2`, `pzstd`, `cat a.gz b.gz`):
//! complete listing and extraction, what may follow the last stream, and limits and damage in
//! later streams (F26).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use ofm_core::{CancelToken, Location};
use ofm_vfs::Vfs;
use ofm_vfs::archive::{
    ArchiveError, ArchiveFormat, ArchiveLimits, ArchiveVfs, LimitKind, PasswordSource,
    detect_format, open_archive,
};

const FORMATS: [ArchiveFormat; 4] = [
    ArchiveFormat::TarGz,
    ArchiveFormat::TarBz2,
    ArchiveFormat::TarXz,
    ArchiveFormat::TarZst,
];

/// Size of the end-of-archive marker.
const END_MARKER: usize = 1024;

fn compress(format: ArchiveFormat, data: &[u8]) -> Vec<u8> {
    match format {
        ArchiveFormat::TarGz => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        ArchiveFormat::TarBz2 => {
            let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        ArchiveFormat::TarXz => xz(data, 0),
        ArchiveFormat::TarZst => zstd::stream::encode_all(data, 1).unwrap(),
        _ => unreachable!(),
    }
}

fn xz(data: &[u8], preset: u32) -> Vec<u8> {
    let options = lzma_rust2::XzOptions::with_preset(preset);
    let mut e = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Deterministic, badly compressible bytes.
fn noise(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("first.txt", b"hello".to_vec()),
        ("dir/big.bin", noise(300_000, 7)),
        ("dir/zeros.bin", vec![0; 100_000]),
        ("last.txt", b"the end".to_vec()),
    ]
}

/// The tar of `files`, cut right after the end-of-archive marker.
fn tar_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, name, data.as_slice()).unwrap();
    }
    tar.into_inner().unwrap()
}

/// Cut points inside a header, inside file data, between entries and inside the end marker.
fn cuts(len: usize) -> Vec<usize> {
    vec![100, 512, 1024 + 300, 150_000, 150_001, 350_000, len - 700]
}

/// `data` cut at `cuts`, each piece compressed on its own.
fn pieces(format: ArchiveFormat, data: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
    let mut from = 0;
    cuts.iter()
        .copied()
        .chain([data.len()])
        .map(|to| {
            let piece = compress(format, &data[from..to]);
            from = to;
            piece
        })
        .collect()
}

struct Archive {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

fn on_disk(bytes: &[u8]) -> Archive {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tar.z");
    std::fs::write(&path, bytes).unwrap();
    Archive { _dir: dir, path }
}

/// Open and read every entry.
fn extract(path: &Path, limits: &ArchiveLimits) -> Result<Vec<(PathBuf, Vec<u8>)>, ArchiveError> {
    let passwords = PasswordSource::none();
    let cancel = CancelToken::new();
    let mut reader = open_archive(path, &passwords, limits, &cancel)?;
    let ids = reader.index().select(&[PathBuf::new()]);
    let mut out = Vec::new();
    reader.visit(&ids, &cancel, &mut |entry, data| {
        let mut bytes = Vec::new();
        data.read_to_end(&mut bytes)
            .map_err(|e| ArchiveError::io(path, e))?;
        if !entry.path.ends_with("dir") {
            out.push((entry.path.clone(), bytes));
        }
        Ok(())
    })?;
    out.sort();
    Ok(out)
}

#[track_caller]
fn assert_complete(bytes: &[u8], files: &[(&str, Vec<u8>)], what: &str) {
    let archive = on_disk(bytes);
    let got =
        extract(&archive.path, &ArchiveLimits::default()).unwrap_or_else(|e| panic!("{what}: {e}"));
    let mut want: Vec<_> = files
        .iter()
        .map(|(n, d)| (PathBuf::from(n), d.clone()))
        .collect();
    want.sort();
    let names = |v: &[(PathBuf, Vec<u8>)]| v.iter().map(|e| e.0.clone()).collect::<Vec<_>>();
    assert_eq!(names(&got), names(&want), "{what}");
    assert!(got == want, "{what}: contents differ");
}

#[track_caller]
fn assert_corrupt(bytes: &[u8], what: &str) {
    let archive = on_disk(bytes);
    match extract(&archive.path, &ArchiveLimits::default()) {
        Err(ArchiveError::Corrupt { .. }) => {}
        other => panic!("{what}: {:?}", other.map(|v| v.len())),
    }
}

#[test]
fn several_streams_list_view_and_extract_completely() {
    let files = files();
    let tar = tar_of(&files);
    for format in FORMATS {
        let bytes = pieces(format, &tar, &cuts(tar.len())).concat();
        let archive = on_disk(&bytes);
        assert_eq!(detect_format(&archive.path).unwrap(), Some(format));
        assert_complete(&bytes, &files, &format!("{format:?}"));

        // View: one entry through the panel's provider.
        let vfs = ArchiveVfs::new(PasswordSource::none());
        let mut view = vfs
            .open_read(&Location::Archive {
                archive: archive.path.clone(),
                inner: "last.txt".into(),
            })
            .unwrap();
        let mut text = String::new();
        view.read_to_string(&mut text).unwrap();
        assert_eq!(text, "the end", "{format:?}");
    }
}

#[test]
fn empty_streams_and_padding_between_streams_are_skipped() {
    let files = files();
    let tar = tar_of(&files);
    for format in FORMATS {
        let empty = compress(format, b"");
        let mut bytes = empty.clone();
        for piece in pieces(format, &tar, &cuts(tar.len())) {
            bytes.extend(&empty);
            bytes.extend([0; 8]);
            bytes.extend(piece);
        }
        assert_complete(&bytes, &files, &format!("{format:?}"));
    }
}

#[test]
fn zeros_and_garbage_after_a_complete_archive_are_ignored() {
    let files = files();
    let tar = tar_of(&files);
    for format in FORMATS {
        let whole = pieces(format, &tar, &cuts(tar.len())).concat();
        for tail in [1, 3, 4, 512, 70_000] {
            let zeros = [whole.clone(), vec![0; tail]].concat();
            assert_complete(&zeros, &files, &format!("{format:?} + {tail} zeros"));
            let garbage = [whole.clone(), noise(tail, 3)].concat();
            assert_complete(&garbage, &files, &format!("{format:?} + {tail} garbage"));
        }
    }
}

/// Without an end-of-archive marker the tar reader needs the bytes behind the last stream.
#[test]
fn without_end_marker_zeros_are_fine_and_garbage_is_corrupt() {
    let files = files();
    let mut tar = tar_of(&files);
    tar.truncate(tar.len() - END_MARKER);
    for format in FORMATS {
        let whole = pieces(format, &tar, &[150_000]).concat();
        assert_complete(&whole, &files, &format!("{format:?} bare"));
        let zeros = [whole.clone(), vec![0; 4096]].concat();
        assert_complete(&zeros, &files, &format!("{format:?} zeros"));
        let garbage = [whole, b"not a stream".to_vec()].concat();
        assert_corrupt(&garbage, &format!("{format:?} garbage"));
    }
}

#[test]
fn damage_in_a_later_stream_never_shortens_the_listing_quietly() {
    let files = files();
    let tar = tar_of(&files);
    // The cut falls between the second and the third entry: the worst place.
    let boundary = 512 * 2 + 512 + 300_000_usize.next_multiple_of(512);
    for format in FORMATS {
        let parts = pieces(format, &tar, &[boundary]);
        let mut bad_magic = parts.concat();
        bad_magic[parts[0].len()] ^= 0xFF;
        assert_corrupt(&bad_magic, &format!("{format:?} magic"));

        let truncated = [&parts[0][..], &parts[1][..parts[1].len() / 2]].concat();
        assert_corrupt(&truncated, &format!("{format:?} truncated"));
    }
}

/// The archive is damaged after indexing and the visitor swallows the errors: the decoder of the
/// later stream must not be called again (bzip2 would abort the process).
#[test]
fn errors_in_a_later_stream_stay_errors() {
    let files = files();
    let tar = tar_of(&files);
    for format in FORMATS {
        // Damaged and cut off: not every codec stores a checksum that would show changed bytes.
        let parts = pieces(format, &tar, &[100_000, 250_000]);
        let archive = on_disk(&parts.concat());
        let passwords = PasswordSource::none();
        let cancel = CancelToken::new();
        let limits = ArchiveLimits::default();
        let mut reader = open_archive(&archive.path, &passwords, &limits, &cancel).unwrap();
        let ids = reader.index().select(&[PathBuf::new()]);
        let mut bad = parts.concat();
        let from = parts[0].len() + parts[1].len() / 3;
        bad[from..from + 200].fill(0x55);
        bad.truncate(parts[0].len() + parts[1].len() / 2);
        std::fs::write(&archive.path, bad).unwrap();
        let result = reader.visit(&ids, &cancel, &mut |_, data| {
            let _ = std::io::copy(data, &mut std::io::sink());
            let _ = data.read(&mut [0; 64]);
            Ok(())
        });
        assert!(result.is_err(), "{format:?}");
    }
}

/// `cat a.tar.gz b.tar.gz` holds two tar archives; like GNU tar without `-i`, only the first one
/// is the archive.
#[test]
fn concatenated_archives_show_the_first() {
    let first = vec![("a", b"1".to_vec())];
    let second = vec![("b", b"2".to_vec())];
    for format in FORMATS {
        let bytes = [
            compress(format, &tar_of(&first)),
            compress(format, &tar_of(&second)),
        ]
        .concat();
        assert_complete(&bytes, &first, &format!("{format:?}"));
    }
}

#[test]
fn endless_empty_streams_are_refused() {
    let tar = tar_of(&files());
    let parts = pieces(ArchiveFormat::TarGz, &tar, &[1536]);
    let empty = compress(ArchiveFormat::TarGz, b"");
    let bytes = [parts[0].clone(), empty.repeat(10_100), parts[1].clone()].concat();
    assert_corrupt(&bytes, "empty members");
}

/// One compressed stream with a checksum (zstd stores none unless asked).
fn checksummed(format: ArchiveFormat, data: &[u8]) -> Vec<u8> {
    if format != ArchiveFormat::TarZst {
        return compress(format, data);
    }
    let mut e = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
    e.include_checksum(true).unwrap();
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Damage only the codec's own check can see: the tar is whole, the end marker included.
fn damaged_trailers(format: ArchiveFormat, good: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    // From the end: gzip CRC32 + size; bzip2 stream CRC; xz footer magic; zstd checksum.
    let at = good.len()
        - match format {
            ArchiveFormat::TarGz => 8,
            ArchiveFormat::TarBz2 => 3,
            ArchiveFormat::TarXz => 1,
            _ => 2,
        };
    let mut flipped = good.to_vec();
    flipped[at] ^= 0x10;
    let cut = good[..good.len() - 3].to_vec();
    vec![("flipped", flipped), ("cut", cut)]
}

#[test]
fn a_damaged_end_of_stream_fails_the_visit() {
    let files = vec![("a", noise(20_000, 5)), ("b", b"bee".to_vec())];
    // As written by GNU tar: padded to a 10 KiB record.
    let mut padded = tar_of(&files);
    padded.resize(padded.len().next_multiple_of(10_240), 0);
    for format in FORMATS {
        for (tar, shape) in [(&tar_of(&files), "bare"), (&padded, "padded")] {
            // One stream, and the end marker in the second of two.
            let split = [
                checksummed(format, &tar[..1000]),
                checksummed(format, &tar[1000..]),
            ];
            for good in [checksummed(format, tar), split.concat()] {
                assert_complete(&good, &files, &format!("{format:?} {shape}"));
                for (kind, bad) in damaged_trailers(format, &good) {
                    let what = format!("{format:?} {shape} {kind}");
                    assert_corrupt(&bad, &what);
                    assert_single_entry(&bad, &what);
                }
            }
        }
    }
}

/// Browsing still works; reading even one entry to the end does not claim success, while a
/// visitor that stops on purpose gets its own error back.
fn assert_single_entry(bytes: &[u8], what: &str) {
    let archive = on_disk(bytes);
    let passwords = PasswordSource::none();
    let cancel = CancelToken::new();
    let limits = ArchiveLimits::default();
    let mut reader = open_archive(&archive.path, &passwords, &limits, &cancel)
        .unwrap_or_else(|e| panic!("{what}: listing: {e}"));
    let first = reader.index().lookup(Path::new("a")).unwrap().id;
    let read = reader.read_entry(first, &mut std::io::sink(), &cancel);
    assert!(
        matches!(read, Err(ArchiveError::Corrupt { .. })),
        "{what}: {read:?}"
    );
    let stopped = reader.visit(&[first], &cancel, &mut |_, _| Err(ArchiveError::Cancelled));
    assert!(
        matches!(stopped, Err(ArchiveError::Cancelled)),
        "{what}: {stopped:?}"
    );
}

/// Only the stream with the end marker is read to its end, not what comes after it.
#[test]
fn damage_behind_the_archive_is_not_looked_at() {
    let files = vec![("a", b"1".to_vec())];
    for format in FORMATS {
        let first = checksummed(format, &tar_of(&files));
        let second = checksummed(format, &tar_of(&files));
        for (kind, bad) in damaged_trailers(format, &second) {
            let bytes = [first.clone(), bad].concat();
            assert_complete(&bytes, &files, &format!("{format:?} {kind}"));
        }
    }
}

fn skippable(len: u32) -> Vec<u8> {
    let mut frame = vec![0x5A, 0x2A, 0x4D, 0x18];
    frame.extend(len.to_le_bytes());
    frame.extend(noise(len as usize, 11));
    frame
}

/// `pzstd` puts a skippable frame in front of every frame, the first one included.
#[test]
fn zstd_skippable_frames() {
    let files = files();
    let tar = tar_of(&files);
    let mut bytes = Vec::new();
    for piece in pieces(ArchiveFormat::TarZst, &tar, &cuts(tar.len())) {
        bytes.extend(skippable(4));
        bytes.extend(piece);
    }
    bytes.extend(skippable(100_000));
    let archive = on_disk(&bytes);
    assert_eq!(
        detect_format(&archive.path).unwrap(),
        Some(ArchiveFormat::TarZst)
    );
    assert_complete(&bytes, &files, "pzstd");
}

fn zstd_with_window(data: &[u8], log: u32) -> Vec<u8> {
    let mut e = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
    e.window_log(log).unwrap();
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

#[track_caller]
fn assert_over_codec_memory(bytes: &[u8], limit: u64, what: &str) {
    let archive = on_disk(bytes);
    let limits = ArchiveLimits {
        max_codec_memory: limit,
        ..ArchiveLimits::default()
    };
    match extract(&archive.path, &limits) {
        Err(ArchiveError::LimitExceeded {
            kind: LimitKind::CodecMemory,
            ..
        }) => {}
        other => panic!("{what}: {:?}", other.map(|v| v.len())),
    }
}

#[test]
fn codec_memory_limit_holds_in_later_streams() {
    let tar = tar_of(&files());
    // Inside the data of the big file, and between two entries.
    for cut in [100_000, 1536] {
        let (head, tail) = tar.split_at(cut);
        let zst = [zstd_with_window(head, 18), zstd_with_window(tail, 23)].concat();
        assert_over_codec_memory(&zst, 4 << 20, &format!("zstd at {cut}"));
        let xz = [xz(head, 0), xz(tail, 6)].concat();
        assert_over_codec_memory(&xz, 4 << 20, &format!("xz at {cut}"));
    }
}

/// Windows above zstd's own default limit (128 MiB) are fine when `ArchiveLimits` allows them.
#[test]
fn zstd_window_up_to_the_configured_limit() {
    let files = files();
    let bytes = zstd_with_window(&tar_of(&files), 28);
    assert_complete(&bytes, &files, "window log 28");
}
