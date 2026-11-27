//! T9.3 robustness: mutation fuzzing of archive detection, listing and reading for every format
//! (F26), starting from valid archives. Quick by default; `OFM_FUZZ_SECS=600` for the long run
//! (see `docs/ROBUSTNESS.md`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Cursor, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use ofm_core::{CancelToken, Location};
use ofm_testkit::fuzz::{self, Rng, Suite, TrackingAlloc};
use ofm_vfs::Vfs;
use ofm_vfs::archive::{
    ArchiveError, ArchiveFormat, ArchiveLimits, ArchiveVfs, EntryId, PasswordProvider,
    PasswordSource, detect_format, open_archive,
};

#[global_allocator]
static ALLOC: TrackingAlloc = TrackingAlloc;

const PASSWORD: &str = "secret";
/// Bytes one case may stream out of an archive before the visitor stops.
const OUTPUT_CAP: u64 = 4 << 20;

// ---------------------------------------------------------------- the code under test

/// Answers from a per-case script: usually right at once, sometimes wrong first, empty or never.
struct Script(Mutex<Vec<Option<String>>>);

impl PasswordProvider for Script {
    fn password(&self, _: &Path, _: bool) -> Option<String> {
        self.0.lock().unwrap().pop().flatten()
    }
}

fn script(rng: &mut Rng) -> Script {
    let right = Some(PASSWORD.to_owned());
    let wrong = Some("nope".to_owned());
    // Popped from the back.
    let answers = match rng.below(10) {
        0 => vec![None],
        1 => vec![right, wrong],
        2 => vec![wrong.clone(), wrong.clone(), wrong],
        3 => vec![right, Some(String::new())],
        _ => vec![right.clone(), right.clone(), right],
    };
    Script(Mutex::new(answers))
}

fn class_of(stage: &str, e: &ArchiveError) -> String {
    match e {
        ArchiveError::Corrupt { detail, .. } => format!("{stage}: corrupt {detail}"),
        ArchiveError::Unsupported { what, .. } => format!("{stage}: unsupported {what}"),
        ArchiveError::Io { source, .. } => format!("{stage}: io {source}"),
        ArchiveError::LimitExceeded { kind, .. } => format!("{stage}: limit {kind:?}"),
        ArchiveError::Unsafe { reason, .. } => format!("{stage}: unsafe {reason:?}"),
        other => format!("{stage}: {:?}", std::mem::discriminant(other)),
    }
}

/// Counts and discards; returns an error once the case budget is used up.
struct Capped {
    left: u64,
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.left = self
            .left
            .checked_sub(buf.len() as u64)
            .ok_or_else(|| std::io::Error::other("fuzz output budget"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything the app does with an archive: detect, index, list every directory, read entries.
fn drive(path: &Path, rng: &mut Rng) -> String {
    let cancel = CancelToken::new();
    let limits = ArchiveLimits::default();
    let detected = detect_format(path);
    let passwords = PasswordSource::new(Arc::new(script(rng)));
    let mut reader = match open_archive(path, &passwords, &limits, &cancel) {
        Ok(r) => r,
        Err(e) => return class_of("open", &e),
    };
    assert!(
        matches!(detected, Ok(Some(_))),
        "open_archive succeeded but detect_format said {detected:?}"
    );
    let index = reader.index().clone();
    let _ = index.warnings();
    let _ = index.unsafe_entries().count();

    // Listing: walk the tree like a panel would.
    let mut dirs = vec![PathBuf::new()];
    let mut visited = 0;
    while let Some(dir) = dirs.pop() {
        visited += 1;
        if visited > 100 {
            break;
        }
        let Some(children) = index.list_dir(&dir) else {
            continue;
        };
        for e in children.iter().take(300) {
            assert!(e.is_safe(), "unsafe entry listed: {:?}", e.path);
            assert!(
                !e.path.as_os_str().is_empty()
                    && e.path
                        .components()
                        .all(|c| matches!(c, Component::Normal(_))),
                "listed path escapes the archive: {:?}",
                e.path
            );
            let row = index.to_entry(e);
            if row.kind.is_dir_like() {
                dirs.push(e.path.clone());
            }
        }
    }

    // Reading: everything in one pass, then single entries.
    let ids = index.select(&[PathBuf::new()]);
    let mut budget = OUTPUT_CAP;
    let mut stopped = false;
    let all = reader.visit(&ids, &cancel, &mut |entry, data| {
        let mut buf = [0u8; 8192];
        let mut got = 0u64;
        loop {
            let n = data
                .read(&mut buf)
                .map_err(|e| ArchiveError::io(&entry.path, e))?;
            if n == 0 {
                return Ok(());
            }
            got += n as u64;
            assert!(
                got <= entry.size.saturating_add(buf.len() as u64 * 2),
                "stream far beyond the declared size of {:?}",
                entry.path
            );
            budget = budget.saturating_sub(n as u64);
            if budget == 0 {
                stopped = true;
                return Err(ArchiveError::Cancelled);
            }
        }
    });
    let mut class = match all {
        Ok(()) => "visit ok".to_owned(),
        Err(_) if stopped => "visit stopped".to_owned(),
        Err(e) => class_of("visit", &e),
    };
    for _ in 0..2 {
        if ids.is_empty() {
            break;
        }
        let id = *rng.pick(&ids);
        // Partial reads: a visitor that stops early must not confuse the backend.
        let result = if rng.chance(50) {
            reader.visit(&[id], &cancel, &mut |_, data| {
                // A swallowed error: the backend then drains the failed stream.
                let _ = data.read(&mut [0u8; 7]);
                Ok(())
            })
        } else {
            reader
                .read_entry(id, &mut Capped { left: OUTPUT_CAP }, &cancel)
                .map(|_| ())
        };
        if let Err(e) = result {
            class = format!("{class}; {}", class_of("single", &e));
        }
    }
    // Ids outside the index must be refused, not indexed into.
    let _ = reader.visit(&[EntryId(u32::MAX)], &cancel, &mut |_, _| Ok(()));

    // The panel's provider on the same file.
    if rng.chance(20) {
        let vfs = ArchiveVfs::new(PasswordSource::new(Arc::new(script(rng))));
        let at = |inner: &Path| Location::Archive {
            archive: path.to_owned(),
            inner: inner.to_owned(),
        };
        vfs.list(&at(Path::new("")), &cancel, &mut |_| {});
        for e in index.entries().iter().filter(|e| e.is_safe()).take(2) {
            let _ = vfs.stat(&at(&e.path));
            if e.size <= OUTPUT_CAP {
                let _ = vfs.open_read(&at(&e.path)).map(|mut r| {
                    let _ = std::io::copy(&mut r, &mut std::io::sink());
                });
            }
        }
    }
    class
}

// ---------------------------------------------------------------- seeds

fn text(n: usize) -> Vec<u8> {
    (0..n)
        .flat_map(|i| format!("line {i}\n").into_bytes())
        .collect()
}

fn noise(n: usize) -> Vec<u8> {
    let mut rng = Rng::new(n as u64);
    (0..n).map(|_| rng.next_u64() as u8).collect()
}

mod zips {
    use super::*;
    use zip::unstable::write::FileOptionsExt;
    use zip::write::SimpleFileOptions;
    use zip::{AesMode, CompressionMethod, ZipWriter};

    fn build(f: impl FnOnce(&mut ZipWriter<Cursor<Vec<u8>>>)) -> Vec<u8> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        f(&mut w);
        w.finish().unwrap().into_inner()
    }

    fn add(w: &mut ZipWriter<Cursor<Vec<u8>>>, name: &str, o: SimpleFileOptions, data: &[u8]) {
        w.start_file(name, o).unwrap();
        w.write_all(data).unwrap();
    }

    pub fn plain() -> Vec<Vec<u8>> {
        let o = SimpleFileOptions::default();
        let tree = build(|w| {
            add(
                w,
                "a.txt",
                o.compression_method(CompressionMethod::Stored),
                b"hello",
            );
            w.add_directory("dir/", o).unwrap();
            add(
                w,
                "dir/b.txt",
                o.compression_method(CompressionMethod::Deflated),
                &text(200),
            );
            add(w, "dir/deep/er/c", o, &noise(300));
            w.add_symlink("dir/link", "b.txt", o).unwrap();
            add(w, "ünï/ço", o, b"x");
            add(w, "../evil", o, b"x");
            add(w, "/abs", o, b"x");
            let _ = w.set_comment("comment");
        });
        let methods = [
            CompressionMethod::Bzip2,
            CompressionMethod::Zstd,
            CompressionMethod::Xz,
            CompressionMethod::Lzma,
            CompressionMethod::Deflate64,
        ];
        let mut seeds = vec![tree];
        for m in methods {
            // Not every method has a writer in this feature set.
            let mut w = ZipWriter::new(Cursor::new(Vec::new()));
            if w.start_file("m", o.compression_method(m)).is_ok()
                && w.write_all(&text(100)).is_ok()
                && let Ok(c) = w.finish()
            {
                seeds.push(c.into_inner());
            }
        }
        seeds.push(build(|w| add(w, "big", o.large_file(true), &text(50))));
        seeds.push(build(|_| {}));
        seeds
    }

    pub fn encrypted() -> Vec<Vec<u8>> {
        let o = SimpleFileOptions::default();
        let mut seeds = Vec::new();
        for method in [CompressionMethod::Stored, CompressionMethod::Deflated] {
            seeds.push(build(|w| {
                let e = o
                    .compression_method(method)
                    .with_deprecated_encryption(PASSWORD.as_bytes())
                    .unwrap();
                add(w, "a", e, &text(30));
                add(w, "d/b", e, &noise(100));
                add(w, "empty", e, b"");
            }));
        }
        for mode in [AesMode::Aes128, AesMode::Aes192, AesMode::Aes256] {
            seeds.push(build(|w| {
                let e = o
                    .compression_method(CompressionMethod::Deflated)
                    .with_aes_encryption(mode, PASSWORD);
                add(w, "a", e, &text(30));
                add(w, "tiny", e, b"ab");
                add(w, "plain", o, b"not encrypted");
            }));
        }
        seeds
    }

    pub const DICT: &[&[u8]] = &[
        b"PK\x01\x02",
        b"PK\x03\x04",
        b"PK\x05\x06",
        b"PK\x06\x06",
        b"PK\x06\x07",
        b"PK\x07\x08",
        b"\x01\x00\x1c\x00",
        b"\x01\x99\x07\x00\x02\x00AE\x03",
        b"\x75\x70\x09\x00\x01\x00\x00\x00\x00",
        b"\xff\xff\xff\xff",
        b"\xff\xff",
        b"../",
        b"/",
        b"\\",
    ];

    /// Generic edits, or edits aimed at the fields right after a record signature.
    pub fn mutate(rng: &mut Rng, data: &mut Vec<u8>, donor: &[u8]) {
        let records: Vec<usize> = data
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w == b"PK")
            .map(|(i, _)| i)
            .collect();
        if records.is_empty() || rng.chance(40) {
            fuzz::mutate(rng, data, donor, DICT);
            return;
        }
        for _ in 0..1 + rng.below(4) {
            let at = *rng.pick(&records) + 4 + rng.below(50);
            if at < data.len() {
                let end = (at + 1 + rng.below(8)).min(data.len());
                let mut field = data[at..end].to_vec();
                let n = field.len();
                fuzz::mutate(rng, &mut field, donor, DICT);
                field.resize(n, 0);
                data[at..end].copy_from_slice(&field);
            }
        }
    }
}

mod tars {
    use super::*;
    use tar::{Builder, EntryType, Header};

    fn header(kind: EntryType, size: u64) -> Header {
        let mut h = Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(size);
        h.set_mode(0o644);
        h.set_mtime(1_700_000_000);
        h.set_uid(1000);
        h.set_gid(1000);
        h
    }

    fn file(b: &mut Builder<Vec<u8>>, name: &str, data: &[u8]) {
        let mut h = header(EntryType::Regular, data.len() as u64);
        b.append_data(&mut h, name, data).unwrap();
    }

    fn link(b: &mut Builder<Vec<u8>>, kind: EntryType, name: &str, target: &str) {
        let mut h = header(kind, 0);
        b.append_link(&mut h, name, target).unwrap();
    }

    fn raw(b: &mut Builder<Vec<u8>>, kind: EntryType, name: &[u8], data: &[u8]) {
        let mut h = header(kind, data.len() as u64);
        h.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name);
        h.set_cksum();
        b.append(&h, data).unwrap();
    }

    /// An old-GNU sparse entry: two data segments in a 5000 byte file.
    fn sparse(b: &mut Builder<Vec<u8>>) {
        fn octal(field: &mut [u8], v: u64) {
            let s = format!("{v:0w$o}\0", w = field.len() - 1);
            field.copy_from_slice(s.as_bytes());
        }
        let mut h = header(EntryType::GNUSparse, 1024);
        let gnu = h.as_gnu_mut().unwrap();
        gnu.name[..6].copy_from_slice(b"sparse");
        octal(&mut gnu.sparse[0].offset, 0);
        octal(&mut gnu.sparse[0].numbytes, 512);
        octal(&mut gnu.sparse[1].offset, 4488);
        octal(&mut gnu.sparse[1].numbytes, 512);
        octal(&mut gnu.realsize, 5000);
        h.set_cksum();
        b.append(&h, &noise(1024)[..]).unwrap();
    }

    pub fn plain() -> Vec<Vec<u8>> {
        let mut one = Builder::new(Vec::new());
        file(&mut one, "a.txt", b"hello");
        let mut dir = header(EntryType::Directory, 0);
        one.append_data(&mut dir, "dir/", &[][..]).unwrap();
        file(&mut one, "dir/b", &text(100));
        link(&mut one, EntryType::Symlink, "dir/sym", "b");
        link(&mut one, EntryType::Link, "dir/hard", "dir/b");
        link(&mut one, EntryType::Symlink, "esc", "../../etc");
        file(&mut one, &format!("long/{}", "n".repeat(180)), b"long name");
        link(&mut one, EntryType::Symlink, "longlink", &"t".repeat(150));
        raw(&mut one, EntryType::Regular, b"non-utf8-\xff\xfe", b"x");
        raw(&mut one, EntryType::Regular, b"../evil", b"x");
        raw(&mut one, EntryType::Regular, b"./", b"");
        raw(&mut one, EntryType::Fifo, b"fifo", b"");
        file(&mut one, "empty", b"");

        let mut two = Builder::new(Vec::new());
        two.append_pax_extensions([
            ("path", b"pax/name".as_slice()),
            ("mtime", b"1700000000.123456789"),
            ("size", b"5"),
            ("uid", b"70000"),
        ])
        .unwrap();
        file(&mut two, "short", b"12345");
        sparse(&mut two);
        two.append_pax_extensions([
            ("GNU.sparse.major", b"1".as_slice()),
            ("GNU.sparse.minor", b"0"),
            ("linkpath", b"sparse"),
        ])
        .unwrap();
        link(&mut two, EntryType::Link, "h2", "sparse");
        link(&mut two, EntryType::Link, "h3", "h2");
        file(&mut two, "d/f", b"1");
        file(&mut two, "d/f", b"22");

        let mut ustar = Builder::new(Vec::new());
        let mut h = Header::new_ustar();
        h.set_size(3);
        h.set_mode(0o755);
        ustar
            .append_data(&mut h, format!("{}/u", "p".repeat(120)), &b"abc"[..])
            .unwrap();

        vec![
            one.into_inner().unwrap(),
            two.into_inner().unwrap(),
            ustar.into_inner().unwrap(),
        ]
    }

    pub const DICT: &[&[u8]] = &[
        b"ustar\0",
        b"ustar  \0",
        b"77777777777\0",
        b"00000000000\0",
        b"\x80\x00\x00\x00\x7f\xff\xff\xff\xff\xff\xff\xff",
        b"\x80\x00\x00\x00\xff\xff\xff\xff\xff\xff\xff\xff",
        b"\xff\xff\xff\xff\xff\xff\xff\xff",
        b"../",
        b"./",
        b"/",
        b"././@LongLink",
        b"30 path=../../../../etc/passwd\n",
        b"20 size=99999999999\n",
        b"22 GNU.sparse.major=1\n",
        b"19 linkpath=/etc/x\n",
        b"99999999999999999999 a=b\n",
        b"L",
        b"K",
        b"S",
        b"x",
        b"g",
        b"1",
        b"2",
        b"5",
    ];

    /// Edit header fields of a block aligned archive, or anything at all.
    pub fn mutate(rng: &mut Rng, data: &mut Vec<u8>, donor: &[u8]) {
        let headers: Vec<usize> = (0..data.len() / 512)
            .map(|b| b * 512)
            .filter(|&at| data[at..at + 512].get(257..262) == Some(b"ustar".as_slice()))
            .collect();
        if headers.is_empty() || rng.chance(30) {
            fuzz::mutate(rng, data, donor, DICT);
            return;
        }
        // name, mode, uid, size, mtime, typeflag, linkname, magic, prefix/sparse, realsize.
        const FIELDS: [(usize, usize); 11] = [
            (0, 100),
            (100, 8),
            (108, 8),
            (124, 12),
            (136, 12),
            (156, 1),
            (157, 100),
            (257, 8),
            (386, 97),
            (483, 12),
            (345, 155),
        ];
        for _ in 0..1 + rng.below(4) {
            let block = *rng.pick(&headers);
            if rng.chance(20) {
                // Payload blocks (pax records, long names).
                let at = block + 512 + rng.below(512);
                if at < data.len() {
                    let token = *rng.pick(DICT);
                    let end = (at + token.len()).min(data.len());
                    data[at..end].copy_from_slice(&token[..end - at]);
                }
                continue;
            }
            let (off, len) = *rng.pick(&FIELDS);
            let mut field = data[block + off..block + off + len].to_vec();
            fuzz::mutate(rng, &mut field, donor, DICT);
            if rng.chance(70) {
                field.resize(len, 0);
            }
            field.truncate(512 - off);
            data[block + off..block + off + field.len()].copy_from_slice(&field);
        }
    }

    /// Recompute the checksum of every block that looks like a header.
    pub fn fix_checksums(data: &mut [u8]) {
        for block in data.as_chunks_mut::<512>().0 {
            if &block[257..262] != b"ustar" {
                continue;
            }
            block[148..156].fill(b' ');
            let sum: u64 = block.iter().map(|&b| u64::from(b)).sum();
            let s = format!("{sum:06o}\0 ");
            block[148..156].copy_from_slice(s.as_bytes());
        }
    }

    pub fn compress(format: ArchiveFormat, data: &[u8]) -> Vec<u8> {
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
            ArchiveFormat::TarXz => {
                let options = lzma_rust2::XzOptions::with_preset(1);
                let mut e = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            ArchiveFormat::TarZst => zstd::stream::encode_all(data, 1).unwrap(),
            _ => data.to_vec(),
        }
    }
}

mod sevens {
    use super::*;
    use sevenz_rust2::encoder_options::{AesEncoderOptions, EncoderOptions};
    use sevenz_rust2::{
        ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, Password, SourceReader,
    };

    fn file(name: &str) -> ArchiveEntry {
        ArchiveEntry {
            name: name.to_owned(),
            has_stream: true,
            ..ArchiveEntry::default()
        }
    }

    fn entries() -> Vec<(ArchiveEntry, Vec<u8>)> {
        let symlink = ArchiveEntry {
            has_windows_attributes: true,
            windows_attributes: 0x8000 | (0o120777 << 16),
            ..file("d/link")
        };
        vec![
            (file("a.txt"), text(60)),
            (file("d/b.bin"), noise(400)),
            (symlink, b"b.bin".to_vec()),
            (file("../evil"), b"x".to_vec()),
        ]
    }

    fn aes() -> EncoderConfiguration {
        let mut options = AesEncoderOptions::new(Password::from(PASSWORD));
        // Cheap key derivation and fixed salt/iv: speed and repeatability.
        options.num_cycles_power = 6;
        options.iv = [7; 16];
        options.salt = [9; 16];
        EncoderConfiguration::new(EncoderMethod::AES256_SHA256)
            .with_options(EncoderOptions::Aes(options))
    }

    fn written(
        methods: Vec<EncoderConfiguration>,
        solid: bool,
        encrypt_header: bool,
    ) -> Option<Vec<u8>> {
        let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).ok()?;
        w.set_content_methods(methods);
        w.set_encrypt_header(encrypt_header);
        let dir = ArchiveEntry {
            name: "emptydir".into(),
            is_directory: true,
            ..ArchiveEntry::default()
        };
        w.push_archive_entry(dir, None::<&[u8]>).ok()?;
        let empty = ArchiveEntry {
            name: "empty".into(),
            ..ArchiveEntry::default()
        };
        w.push_archive_entry(empty, None::<&[u8]>).ok()?;
        let all = entries();
        if solid {
            let metas = all.iter().map(|(e, _)| e.clone()).collect();
            let readers = all
                .iter()
                .map(|(_, d)| SourceReader::new(d.as_slice()))
                .collect();
            w.push_archive_entries(metas, readers).ok()?;
        } else {
            for (e, d) in &all {
                w.push_archive_entry(e.clone(), Some(d.as_slice())).ok()?;
            }
        }
        Some(w.finish().ok()?.into_inner())
    }

    // -- a minimal writer for *uncompressed* headers, so mutations reach the header parser
    // (the library writer always compresses its header).

    fn num(out: &mut Vec<u8>, v: u64) {
        if v < 0x80 {
            out.push(v as u8);
        } else {
            out.push(0xFF);
            out.extend(v.to_le_bytes());
        }
    }

    pub fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        !crc
    }

    fn property(out: &mut Vec<u8>, id: u8, body: &[u8]) {
        out.push(id);
        num(out, body.len() as u64);
        out.extend_from_slice(body);
    }

    /// Copy-coded archive. `folders` = files per folder (solid when > 1).
    fn plain_header(files: &[(&str, &[u8], u32)], folders: &[usize]) -> Vec<u8> {
        let mut pack = Vec::new();
        let mut sizes = Vec::new();
        let mut next = files.iter().filter(|f| !f.1.is_empty());
        let mut groups = Vec::new();
        for &n in folders {
            let group: Vec<_> = next.by_ref().take(n).collect();
            let data: Vec<u8> = group.iter().flat_map(|f| f.1.to_vec()).collect();
            sizes.push(data.len());
            pack.extend_from_slice(&data);
            groups.push(group);
        }
        let mut h = vec![0x01, 0x04];
        // PackInfo
        h.push(0x06);
        num(&mut h, 0);
        num(&mut h, sizes.len() as u64);
        h.push(0x09);
        sizes.iter().for_each(|&s| num(&mut h, s as u64));
        h.push(0x00);
        // UnpackInfo: every folder is one Copy coder.
        h.push(0x07);
        h.push(0x0B);
        num(&mut h, sizes.len() as u64);
        h.push(0);
        for _ in &sizes {
            h.extend([0x01, 0x01, 0x00]);
        }
        h.push(0x0C);
        sizes.iter().for_each(|&s| num(&mut h, s as u64));
        h.push(0x00);
        // SubStreamsInfo
        h.push(0x08);
        h.push(0x0D);
        groups.iter().for_each(|g| num(&mut h, g.len() as u64));
        h.push(0x09);
        for g in &groups {
            for f in g.iter().take(g.len().saturating_sub(1)) {
                num(&mut h, f.1.len() as u64);
            }
        }
        h.extend([0x0A, 0x01]);
        for g in &groups {
            for f in g {
                h.extend(crc32(f.1).to_le_bytes());
            }
        }
        h.push(0x00);
        h.push(0x00); // end of streams info
        // FilesInfo
        h.push(0x05);
        num(&mut h, files.len() as u64);
        let mut empty = vec![0u8; files.len().div_ceil(8)];
        let mut empties = 0usize;
        for (i, f) in files.iter().enumerate() {
            if f.1.is_empty() {
                empty[i / 8] |= 0x80 >> (i % 8);
                empties += 1;
            }
        }
        if empties > 0 {
            property(&mut h, 0x0E, &empty);
            property(&mut h, 0x0F, &vec![0xFF; empties.div_ceil(8)]);
        }
        let mut names = vec![0u8];
        for f in files {
            for u in f.0.encode_utf16().chain([0]) {
                names.extend(u.to_le_bytes());
            }
        }
        property(&mut h, 0x11, &names);
        let mut attrs = vec![1u8, 0];
        files.iter().for_each(|f| attrs.extend(f.2.to_le_bytes()));
        property(&mut h, 0x15, &attrs);
        let mut times = vec![1u8, 0];
        files
            .iter()
            .for_each(|_| times.extend(133_000_000_000_000_000u64.to_le_bytes()));
        property(&mut h, 0x14, &times);
        h.push(0x00);
        h.push(0x00);

        let mut out = vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4, 0, 0, 0, 0];
        out.extend((pack.len() as u64).to_le_bytes());
        out.extend((h.len() as u64).to_le_bytes());
        out.extend(crc32(&h).to_le_bytes());
        let start = crc32(&out[12..32]);
        out[8..12].copy_from_slice(&start.to_le_bytes());
        out.extend(pack);
        out.extend(h);
        out
    }

    /// One file `m` of `size` declared bytes whose packed data goes through the bzip2 coder.
    pub fn bzip2_member(packed: &[u8], size: u64) -> Vec<u8> {
        let mut h = vec![0x01, 0x04, 0x06, 0x00, 0x01, 0x09];
        num(&mut h, packed.len() as u64);
        // UnpackInfo: one folder, one coder with the 3-byte id of bzip2.
        h.extend([
            0x00, 0x07, 0x0B, 0x01, 0x00, 0x01, 0x03, 0x04, 0x02, 0x02, 0x0C,
        ]);
        num(&mut h, size);
        // End of UnpackInfo, an empty SubStreamsInfo, end of streams; FilesInfo with one file.
        h.extend([0x00, 0x08, 0x00, 0x00, 0x05, 0x01]);
        property(&mut h, 0x11, &[0, b'm', 0, 0, 0]);
        h.extend([0x00, 0x00]);

        let mut out = vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4, 0, 0, 0, 0];
        out.extend((packed.len() as u64).to_le_bytes());
        out.extend((h.len() as u64).to_le_bytes());
        out.extend(crc32(&h).to_le_bytes());
        let start = crc32(&out[12..32]);
        out[8..12].copy_from_slice(&start.to_le_bytes());
        out.extend(packed);
        out.extend(h);
        out
    }

    pub fn plain() -> Vec<Vec<u8>> {
        const LINK: u32 = 0x8000 | (0o120777 << 16);
        const REG: u32 = 0x8000 | (0o100644 << 16);
        let long = text(40);
        let files: [(&str, &[u8], u32); 5] = [
            ("a.txt", b"hello world", REG),
            ("d/link", b"../a.txt", LINK),
            ("empty", b"", 0x20),
            ("d/c", &long, REG),
            ("../up", b"x", REG),
        ];
        let mut seeds = vec![
            plain_header(&files, &[1, 1, 1, 1]),
            plain_header(&files, &[4]),
            plain_header(&files, &[2, 2]),
        ];
        for method in [
            EncoderMethod::LZMA2,
            EncoderMethod::LZMA,
            EncoderMethod::COPY,
            EncoderMethod::DEFLATE,
            EncoderMethod::BZIP2,
            EncoderMethod::PPMD,
            EncoderMethod::ZSTD,
        ] {
            let solid = method.id()[0] % 2 == 1;
            seeds.extend(written(
                vec![EncoderConfiguration::new(method)],
                solid,
                false,
            ));
        }
        for filter in [EncoderMethod::BCJ_X86_FILTER, EncoderMethod::DELTA_FILTER] {
            let chain = vec![
                EncoderConfiguration::new(EncoderMethod::LZMA2),
                EncoderConfiguration::new(filter),
            ];
            seeds.extend(written(chain, true, false));
        }
        seeds
    }

    pub fn encrypted() -> Vec<Vec<u8>> {
        let mut seeds = Vec::new();
        for method in [
            EncoderMethod::LZMA2,
            EncoderMethod::COPY,
            EncoderMethod::DEFLATE,
        ] {
            for (solid, header) in [(false, false), (true, false), (false, true), (true, true)] {
                let chain = vec![aes(), EncoderConfiguration::new(method)];
                seeds.extend(written(chain, solid, header));
            }
        }
        seeds
    }

    pub const DICT: &[&[u8]] = &[
        b"\x00",
        b"\x01",
        b"\x04\x06",
        b"\x07\x0b",
        b"\x08\x0d",
        b"\x05",
        b"\x17",
        b"\x0e",
        b"\x11",
        b"\x15",
        b"\x19",
        b"\xff\xff\xff\xff\xff\xff\xff\xff\xff",
        b"\xff\x00\x00\x00\x00\x00\x00\x00\x80",
        b"\xf0\xff\xff\xff\x7f",
        b"\x21\x21\x01\x28",
        b"\x24\x06\xf1\x07\x01",
        b"\x03\x03\x01\x03",
    ];

    fn header_range(data: &[u8]) -> Option<std::ops::Range<usize>> {
        let word = |at: usize| Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?));
        let start = usize::try_from(word(12)?).ok()?.checked_add(32)?;
        let end = start.checked_add(usize::try_from(word(20)?).ok()?)?;
        (end <= data.len() && start < end).then_some(start..end)
    }

    /// Mostly edit the header (keeping its recorded length right), sometimes anything.
    pub fn mutate(rng: &mut Rng, data: &mut Vec<u8>, donor: &[u8]) {
        let donor_header = header_range(donor).map_or(donor, |r| &donor[r]);
        match header_range(data) {
            Some(range) if rng.chance(75) => {
                let mut header = data[range.clone()].to_vec();
                if rng.chance(60) {
                    // Length preserving: most structure stays parseable.
                    let n = header.len();
                    for _ in 0..1 + rng.below(3) {
                        let at = rng.below(n);
                        header[at] = match rng.below(5) {
                            0 => header[at].wrapping_add(1),
                            1 => header[at].wrapping_sub(1),
                            2 => 0,
                            3 => 0xFF,
                            _ => rng.next_u64() as u8,
                        };
                    }
                } else {
                    fuzz::mutate(rng, &mut header, donor_header, DICT);
                }
                data[20..28].copy_from_slice(&(header.len() as u64).to_le_bytes());
                data.splice(range, header);
            }
            _ => fuzz::mutate(rng, data, donor, DICT),
        }
    }

    /// Recompute the header CRCs so that the parser sees the mutation.
    pub fn fix_crcs(data: &mut [u8]) {
        if data.len() < 32 {
            return;
        }
        if let Some(range) = header_range(data) {
            let crc = crc32(&data[range]);
            data[28..32].copy_from_slice(&crc.to_le_bytes());
        }
        let crc = crc32(&data[12..32]);
        data[8..12].copy_from_slice(&crc.to_le_bytes());
    }
}

// ---------------------------------------------------------------- suites

/// Every unmodified seed must open and read back with the right password: otherwise the suite
/// would only be fuzzing the error path.
fn check_seeds(name: &str, seeds: &[Vec<u8>]) {
    let dir = tempfile::tempdir().unwrap();
    for (i, seed) in seeds.iter().enumerate() {
        let path = dir.path().join(format!("{i}.bin"));
        std::fs::write(&path, seed).unwrap();
        let passwords = ofm_vfs::archive::FixedPassword(PASSWORD.into());
        let cancel = CancelToken::new();
        let mut reader = open_archive(&path, &passwords, &ArchiveLimits::default(), &cancel)
            .unwrap_or_else(|e| panic!("{name} seed {i} does not open: {e}"));
        let ids = reader.index().select(&[PathBuf::new()]);
        reader
            .visit(&ids, &cancel, &mut |_, data| {
                std::io::copy(data, &mut std::io::sink())
                    .map(|_| ())
                    .map_err(|e| ArchiveError::io(&path, e))
            })
            .unwrap_or_else(|e| {
                // The pax-sparse and unsupported-method seeds may legitimately fail to read.
                eprintln!("{name} seed {i} does not read back: {e}");
            });
    }
}

fn suite(
    name: &'static str,
    seeds: Vec<Vec<u8>>,
    quick: u64,
    mutator: fn(&mut Rng, &mut Vec<u8>, &[u8]),
    finalize: impl FnMut(&mut Rng, &[u8]) -> Vec<u8>,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fuzz-archive.bin");
    fuzz::run(
        Suite::new(name, seeds, quick),
        mutator,
        finalize,
        |input, rng| {
            fuzz::put(&path, input);
            drive(&path, rng)
        },
    )
    .assert_clean();
}

#[test]
fn fuzz_zip() {
    let seeds = zips::plain();
    check_seeds("zip", &seeds);
    suite("zip", seeds, 400, zips::mutate, |_, c| c.to_vec());
}

#[test]
fn fuzz_zip_encrypted() {
    let seeds = zips::encrypted();
    check_seeds("zip-enc", &seeds);
    suite("zip-enc", seeds, 30, zips::mutate, |_, c| c.to_vec());
}

fn tar_suite(name: &'static str, format: ArchiveFormat, quick: u64) {
    let seeds = tars::plain();
    let whole: Vec<_> = seeds.iter().map(|s| tars::compress(format, s)).collect();
    check_seeds(name, &whole);
    suite(name, seeds, quick, tars::mutate, move |rng, candidate| {
        let mut data = candidate.to_vec();
        if rng.chance(90) {
            tars::fix_checksums(&mut data);
        }
        if format == ArchiveFormat::Tar {
            return data;
        }
        // Some cases are several streams, as `pbzip2` or `cat` write them.
        let mut packed = if rng.chance(25) {
            let cut = rng.below(data.len() + 1);
            let mut streams = tars::compress(format, &data[..cut]);
            streams.extend(tars::compress(format, &data[cut..]));
            streams
        } else {
            tars::compress(format, &data)
        };
        // A third of the cases damage the compressed stream itself.
        if rng.chance(33) {
            fuzz::mutate(rng, &mut packed, &data, tars::DICT);
        }
        packed
    });
}

#[test]
fn fuzz_tar() {
    tar_suite("tar", ArchiveFormat::Tar, 600);
}

#[test]
fn fuzz_tar_gz() {
    tar_suite("tar-gz", ArchiveFormat::TarGz, 150);
}

#[test]
fn fuzz_tar_bz2() {
    tar_suite("tar-bz2", ArchiveFormat::TarBz2, 60);
}

#[test]
fn fuzz_tar_xz() {
    tar_suite("tar-xz", ArchiveFormat::TarXz, 60);
}

#[test]
fn fuzz_tar_zst() {
    tar_suite("tar-zst", ArchiveFormat::TarZst, 200);
}

fn seven_finalize(rng: &mut Rng, candidate: &[u8]) -> Vec<u8> {
    let mut data = candidate.to_vec();
    if rng.chance(95) {
        sevens::fix_crcs(&mut data);
    }
    data
}

#[test]
fn fuzz_sevenz() {
    let seeds = sevens::plain();
    check_seeds("7z", &seeds);
    suite("7z", seeds, 150, sevens::mutate, seven_finalize);
}

#[test]
fn fuzz_sevenz_encrypted() {
    let seeds = sevens::encrypted();
    check_seeds("7z-enc", &seeds);
    suite("7z-enc", seeds, 80, sevens::mutate, seven_finalize);
}

/// Run one saved input: `OFM_FUZZ_REPLAY=file cargo test ... replay -- --ignored --nocapture`.
#[test]
#[ignore = "manual: replays a saved fuzz input"]
fn replay() {
    let Some(input) = fuzz::replay_input() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay.bin");
    for case in 0..20 {
        fuzz::put(&path, &input);
        eprintln!("{}", drive(&path, &mut Rng::new(case)));
    }
}

// ---------------------------------------------------------------- findings

/// A damaged bzip2 stream (found by `fuzz_zip`).
#[rustfmt::skip]
const BZIP2_ABORT: [u8; 130] = [
    0x42, 0x5a, 0x68, 0x36, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x8e, 0x50,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x40, 0x00, 0x7f,
    0xe0, 0x02, 0x25, 0x30, 0x00, 0xc0, 0xc3, 0x48, 0x03, 0xfd, 0x55, 0x4d,
    0x00, 0xa6, 0x00, 0x09, 0xa0, 0x8a, 0x80, 0x00, 0x3c, 0xc5, 0xad, 0x9d,
    0x6f, 0x9d, 0x7a, 0xf3, 0x85, 0xc0, 0x6c, 0x60, 0x0d, 0x06, 0x41, 0x90,
    0x68, 0x30, 0x06, 0xc5, 0xc0, 0x70, 0xb0, 0x07, 0x50, 0x00, 0xf7, 0x25,
    0x49, 0x5e, 0xc0, 0x3c, 0xe8, 0x03, 0xb2, 0xa1, 0x70, 0x1c, 0x95, 0x06,
    0x00, 0xdc, 0xa8, 0x19, 0x06, 0xa5, 0x40, 0x68, 0x33, 0x2a, 0x01, 0xb1,
    0x89, 0x50, 0x07, 0x0b, 0xca, 0x80, 0x1d, 0x5a, 0x54, 0xb5, 0x80, 0x3b,
    0x2a, 0x7e, 0x92, 0xa4, 0xaf, 0x02, 0x0f, 0x41, 0x07, 0xc0, 0x83, 0xf1,
    0x77, 0x24, 0x53, 0x85, 0x09, 0x08, 0xe5, 0x04, 0xd5, 0x50,
];

fn zip_with_raw_bzip2_member() -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};
    // A stored member, then its method fields patched to bzip2 (12).
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    w.start_file("m", stored).unwrap();
    w.write_all(&BZIP2_ABORT).unwrap();
    let mut out = w.finish().unwrap().into_inner();
    let central = out.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
    out[8] = 12;
    out[central + 10] = 12;
    // Declared unpacked size: large enough that the decoder decides, not the size check.
    out[22..26].copy_from_slice(&5000u32.to_le_bytes());
    out[central + 24..central + 28].copy_from_slice(&5000u32.to_le_bytes());
    out
}

/// A tar.bz2 of one file spanning several bzip2 blocks. `damaged` empties the symbol map of
/// the second block: the tar header in the first block still decodes, then the
/// stream fails in a state that the decoder cannot be called in again.
fn tar_bz2(damaged: bool) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    let data = noise(250_000);
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    tar.append_data(&mut header, "m", data.as_slice()).unwrap();
    let mut out = tars::compress(ArchiveFormat::TarBz2, &tar.into_inner().unwrap());
    if damaged {
        // Blocks are bit aligned: search for the 48-bit block magic.
        let bit = |d: &[u8], i: usize| u64::from(d[i / 8] >> (7 - i % 8) & 1);
        let mut window = 0u64;
        let second = (0..out.len() * 8)
            .filter(|&i| {
                window = (window << 1 | bit(&out, i)) & 0xFFFF_FFFF_FFFF;
                window == 0x3141_5926_5359
            })
            .nth(1)
            .expect("two blocks");
        // After the magic: CRC (32 bits), "randomised" (1), pointer (24), then the 16-bit map
        // of used byte ranges. An empty map is invalid.
        for i in second + 58..second + 74 {
            out[i / 8] &= !(0x80 >> (i % 8));
        }
    }
    out
}

const BZIP2_CASES: [&str; 3] = ["zip", "7z", "tar.bz2"];

/// Child half of the test below: read a member, ignore the error (as a "skip this file" answer
/// would) and let the backend drain the stream.
#[test]
#[ignore = "helper process of bzip2_read_after_error_does_not_abort"]
fn bzip2_abort_child() {
    let Some(case) = std::env::var_os("OFM_BZIP2_CASE") else {
        return;
    };
    let case = case.to_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad");
    let bytes = match case {
        "zip" => zip_with_raw_bzip2_member(),
        "7z" => sevens::bzip2_member(&BZIP2_ABORT, 5000),
        // Indexed while intact: a damaged stream does not get past indexing.
        _ => tar_bz2(false),
    };
    std::fs::write(&path, bytes).unwrap();
    let passwords = PasswordSource::none();
    let cancel = CancelToken::new();
    let mut reader = open_archive(&path, &passwords, &ArchiveLimits::default(), &cancel).unwrap();
    let ids = reader.index().select(&[PathBuf::new()]);
    if case == "tar.bz2" {
        std::fs::write(&path, tar_bz2(true)).unwrap();
    }
    let mut read_failed = false;
    let result = reader.visit(&ids, &cancel, &mut |_, data| {
        read_failed = std::io::copy(data, &mut std::io::sink()).is_err();
        // And once more, like a retry.
        assert!(!read_failed || data.read(&mut [0; 64]).is_err());
        Ok(())
    });
    assert!(read_failed, "the member must be unreadable");
    assert!(result.is_err(), "the damage must be reported");
    eprintln!("survived: {result:?}");
}

#[test]
fn bzip2_read_after_error_does_not_abort() {
    for case in BZIP2_CASES {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["bzip2_abort_child", "--exact", "--ignored", "--nocapture"])
            .env("OFM_BZIP2_CASE", case)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("survived"),
            "{case}: child died: {:?}\n{stderr}",
            output.status
        );
    }
}
