//! T9.3 robustness: mutation fuzzing of the viewer backend (F21) — detection, decoding, line
//! index, wrapping, hex, search and preview, with every encoding. Quick by default;
//! `OFM_FUZZ_SECS=600` for the long run (see `docs/ROBUSTNESS.md`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::atomic::AtomicU64;

use ofm_core::CancelToken;
use ofm_testkit::fuzz::{self, Rng, Suite, TrackingAlloc};
use ofm_viewer::{
    DETECT_LEN, Document, Encoding, LineIndex, Needle, PreviewProvider, SearchOptions,
    TextPreviewProvider, align_down_to_boundary, align_up_to_boundary, decode_range,
    detect_encoding, find_next, find_prev, goto_line, goto_offset, hex_rows, hex_rows_from,
    index_document, slice_columns, wrap_line,
};

#[global_allocator]
static ALLOC: TrackingAlloc = TrackingAlloc;

/// Lines (content ranges) as the viewer defines them: LF, CRLF, lone CR; no phantom last line.
fn naive_lines(data: &[u8]) -> Vec<std::ops::Range<u64>> {
    let mut out = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    while i < data.len() {
        if data[i] == b'\n' || data[i] == b'\r' {
            out.push(start as u64..i as u64);
            if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < data.len() {
        out.push(start as u64..data.len() as u64);
    }
    out
}

fn check_index(data: &[u8], doc: &Document, rng: &mut Rng) {
    let want = naive_lines(data);
    let mut index = LineIndex::new();
    let mut rest = data;
    while !rest.is_empty() {
        let max = if rng.chance(50) { 4 } else { 5000 };
        let n = (1 + rng.below(max)).min(rest.len());
        index.index_chunk(&rest[..n]);
        if rng.chance(5) {
            index.index_chunk(&[]);
        }
        rest = &rest[n..];
        // Queries on a partial index must stay in range.
        let probe = rng.below(index.line_count() + 2);
        if let Some(r) = index.line_range(probe) {
            assert!(
                r.start <= r.end && r.end <= data.len() as u64,
                "partial {r:?}"
            );
        }
        let _ = index.line_containing(rng.below(data.len() + 2) as u64);
    }
    index.finish();
    let built = index_document(doc, &CancelToken::new(), &AtomicU64::new(0)).unwrap();
    for idx in [&index, &built] {
        assert_eq!(idx.line_count(), want.len(), "line count");
        for _ in 0..20 {
            let n = rng.below(want.len() + 1);
            assert_eq!(idx.line_range(n), want.get(n).cloned(), "line {n}");
            assert_eq!(goto_line(idx, n), want.get(n).map(|r| r.start));
        }
        if !want.is_empty() {
            let off = rng.below(data.len()) as u64;
            let n = idx.line_containing(off);
            assert!(want[n].start <= off, "line_containing({off}) = {n}");
        }
    }
}

fn check_wrap(line: &str, rng: &mut Rng) {
    let width = *rng.pick(&[0, 1, 2, 3, 5, 80, usize::MAX]);
    let tab = *rng.pick(&[0, 1, 2, 4, 8, 17, 1000]);
    let segments = wrap_line(line, width, tab);
    let mut at = 0;
    for s in &segments {
        assert_eq!(s.start_byte, at, "wrap segments are contiguous");
        let _ = &line[s.start_byte..s.end_byte];
        assert!(s.start_col <= s.end_col);
        at = s.end_byte;
    }
    assert_eq!(at, line.len(), "wrap covers the line");
    for _ in 0..4 {
        let start_col = match rng.below(4) {
            0 => 0,
            1 => rng.below(8),
            2 => rng.below(line.len() * 2 + 2),
            _ => usize::MAX - rng.below(3),
        };
        if let Some(s) = slice_columns(line, start_col, width, tab) {
            let _ = &line[s.start_byte..s.end_byte];
        }
    }
}

fn check_decode(data: &[u8], rng: &mut Rng) {
    for encoding in Encoding::ALL {
        let _ = (encoding.name(), encoding.label(), encoding.bytes_per_unit());
        for _ in 0..3 {
            let from = rng.below(data.len() + 1);
            let to = from + rng.below((data.len() - from).min(2000) + 1);
            let offset = rng.below(data.len() + 5);
            let down = align_down_to_boundary(encoding, data, offset);
            let up = align_up_to_boundary(encoding, data, offset);
            assert!(down <= data.len() && down <= offset);
            assert!(up <= data.len() + 1 && up >= offset.min(data.len()));
            let text = decode_range(encoding, &data[from..to]);
            // One U+FFFD (3 bytes of UTF-8) per input byte at most.
            assert!(text.len() <= (to - from) * 3 + 3);
        }
        let from = rng.below(data.len() + 1);
        let to = from + rng.below((data.len() - from).min(600) + 1);
        for line in decode_range(encoding, &data[from..to]).lines().take(4) {
            check_wrap(line, rng);
        }
    }
}

fn needle(data: &[u8], encoding: Encoding, rng: &mut Rng) -> Needle {
    let from = rng.below(data.len() + 1);
    let to = (from + 1 + rng.below(12)).min(data.len());
    match rng.below(5) {
        0 => Needle::Hex(data[from..to].to_vec()),
        1 => Needle::Text(decode_range(encoding, &data[from..to]).into_owned()),
        2 => Needle::Text(rng.tokens(&["a", "A", "ß", "я", "日", "\0", "\n", "😀", " "], 4)),
        3 => Needle::Hex(rng.bytes(3)),
        _ => Needle::Regex(rng.tokens(
            &[
                "a", ".", "*", "+", "?", "^", "$", "\\b", "(", ")", "|", "[", "]", "{2,}", "\\x00",
                "\\xff", "(?-u)", "(?i)", "я", "\\n", "{1000}",
            ],
            8,
        )),
    }
}

fn check_search(data: &[u8], doc: &Document, rng: &mut Rng, rounds: usize) {
    let cancel = CancelToken::new();
    for _ in 0..rounds {
        let encoding = *rng.pick(&Encoding::ALL);
        let options = SearchOptions {
            case_sensitive: rng.chance(50),
            wrap: rng.chance(50),
        };
        let needle = needle(data, encoding, rng);
        let hex = match &needle {
            Needle::Hex(v) => Some(v.clone()),
            _ => None,
        };
        let empty_regex = match &needle {
            Needle::Regex(p) => regex::bytes::Regex::new(p).is_ok_and(|re| {
                [&b""[..], b"a", b" ", b"a\0", data]
                    .iter()
                    .any(|s| re.find_iter(s).any(|m| m.is_empty()))
            }),
            _ => false,
        };
        let Ok(prepared) = needle.prepare(encoding, &options) else {
            continue;
        };
        // Known UTF-16 bugs (reproduced by the ignored tests below): skip their triggers so that
        // the fuzzer keeps going.
        if prepared.unit_align() == 2 && (empty_regex || data.len() > 16 << 10) {
            continue;
        }
        let from = match rng.below(5) {
            0 => 0,
            1 => doc.len(),
            2 => u64::MAX,
            _ => rng.below(data.len() + 1) as u64,
        };
        let next = find_next(doc, &prepared, from, &options, &cancel).unwrap();
        // Another known bug: find_prev never returns for a regex that matches empty.
        let prev = if empty_regex {
            None
        } else {
            find_prev(doc, &prepared, from, &options, &cancel).unwrap()
        };
        for m in [next, prev].into_iter().flatten() {
            assert!(m.offset + m.len as u64 <= doc.len(), "match out of range");
            assert!(
                m.offset.is_multiple_of(prepared.unit_align() as u64),
                "misaligned match"
            );
            if let Some(v) = &hex {
                let at = m.offset as usize;
                assert_eq!(&data[at..at + m.len], v.as_slice(), "not the needle");
            }
        }
        // Hex search against a naive reference (alignment 2 in UTF-16 modes).
        if let Some(v) = &hex
            && !options.wrap
        {
            let align = prepared.unit_align();
            let hit = |i: &usize| i.is_multiple_of(align) && data[*i..].starts_with(v);
            let from = from.min(data.len() as u64) as usize;
            assert_eq!(
                next.map(|m| m.offset as usize),
                (from..data.len()).find(|i| hit(i)),
                "find_next from {from} needle {v:?} align {align}"
            );
            // Known bug: find_prev misses occurrences of needles that overlap themselves.
            let overlapping = (1..v.len()).any(|k| v[k..] == v[..v.len() - k]);
            if !overlapping {
                assert_eq!(
                    prev.map(|m| m.offset as usize),
                    (0..from).rev().find(|i| hit(i)),
                    "find_prev from {from} needle {v:?} align {align}"
                );
            }
        }
    }
}

fn drive(path: &Path, data: &[u8], rng: &mut Rng) -> String {
    fuzz::put(path, data);
    let doc = Document::open(path).unwrap();
    assert_eq!(doc.len(), data.len() as u64);
    let detection = detect_encoding(&data[..data.len().min(DETECT_LEN)]);
    assert!(detection.bom_len <= data.len());
    let _: Result<Encoding, ()> = String::from_utf8_lossy(&data[..data.len().min(12)]).parse();

    check_decode(data, rng);
    check_index(data, &doc, rng);

    let from_row = match rng.below(4) {
        0 => 0,
        1 => u64::MAX - rng.below(2) as u64,
        _ => rng.below(data.len() / 16 + 2) as u64,
    };
    let rows = hex_rows_from(&doc, from_row, rng.below(60)).unwrap();
    assert!(
        rows.iter()
            .all(|r| r.offset < doc.len() && r.bytes.len() <= 16)
    );
    let _ = hex_rows(data, 0, rng.below(data.len() / 16 + 2), rng.below(60));
    let _ = goto_offset(&doc, from_row);
    let _ = doc.read_range(from_row, 100);

    check_search(data, &doc, rng, 12);

    let provider = TextPreviewProvider {
        max_lines: rng.below(50),
        max_bytes: rng.below(5000),
    };
    let preview = provider.preview(path, &CancelToken::new());

    // Now and then: the same content blown up past the 1 MiB search window / 4 MiB index chunk.
    if !data.is_empty() && rng.below(150) == 0 {
        let target = *rng.pick(&[(1 << 20) + 70_000, (4 << 20) + 100]);
        let mut big = data.repeat(target / data.len() + 1);
        big.truncate(target + rng.below(16));
        fuzz::put(path, &big);
        let doc = Document::open(path).unwrap();
        check_index(&big, &doc, rng);
        check_search(&big, &doc, rng, 1);
    }
    format!(
        "{:?} bom{} {}",
        detection.encoding,
        detection.bom_len,
        preview.map_or("nopreview", |_| "preview")
    )
}

fn seeds() -> Vec<Vec<u8>> {
    let sample =
        "Hello, world!\r\nПривет\tмир\rÄÖÜ ß\n日本語テキスト e\u{301} 😀\u{200d}👩\n\n\tx\ty\n";
    let mut out: Vec<Vec<u8>> = vec![
        Vec::new(),
        sample.as_bytes().to_vec(),
        [&[0xEF, 0xBB, 0xBF][..], sample.as_bytes()].concat(),
        (0u8..=255).cycle().take(2000).collect(),
        vec![0; 100],
        "a".repeat(5000).into_bytes(),
        b"\r\n\r\r\n\n\r".to_vec(),
    ];
    let le: Vec<u8> = sample.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let be: Vec<u8> = sample.encode_utf16().flat_map(u16::to_be_bytes).collect();
    out.push([&[0xFF, 0xFE][..], &le].concat());
    out.push([&[0xFE, 0xFF][..], &be].concat());
    out.push(le);
    out.push(be);
    for e in [
        encoding_rs::WINDOWS_1251,
        encoding_rs::IBM866,
        encoding_rs::KOI8_R,
        encoding_rs::WINDOWS_1252,
    ] {
        let text = "Привет, мир! Это обычный русский текст.\nÄpfel café\n".repeat(4);
        out.push(e.encode(&text).0.into_owned());
    }
    out
}

#[test]
fn fuzz_viewer() {
    const DICT: &[&[u8]] = &[
        b"\r",
        b"\n",
        b"\r\n",
        b"\t",
        b"\0",
        b"\xef\xbb\xbf",
        b"\xff\xfe",
        b"\xfe\xff",
        b"\xed\xa0\x80",
        b"\xf4\x90\x80\x80",
        b"\xc0\xaf",
        b"\xe2\x80\x8d",
        b"\xcc\x81",
        b"\x00\xd8",
        b"\xd8\x00",
        b"\x00\xdc",
        b"\xe6\x97\xa5",
        b"\xf0\x9f\x98\x80",
        b"\x80",
        b"\x98",
        b"\x1b[31m",
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("viewer.bin");
    fuzz::run(
        Suite::new("viewer", seeds(), 250),
        |rng, data, donor| fuzz::mutate(rng, data, donor, DICT),
        |_, c| c.to_vec(),
        |input, rng| drive(&path, input, rng),
    )
    .assert_clean();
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
        let start = std::time::Instant::now();
        let class = drive(&path, &input, &mut Rng::new(case));
        eprintln!("{case}: {class} {:?}", start.elapsed());
    }
}

// ---------------------------------------------------------------- found by review of the code

/// Runs `search` on a helper thread, cancels it after `patience`, and reports whether it returned
/// within a further two seconds.
fn returns_in_time(
    data: Vec<u8>,
    backward: bool,
    case_sensitive: bool,
    patience: std::time::Duration,
) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("q.bin");
    std::fs::write(&path, data).unwrap();
    let doc = Document::open(&path).unwrap();
    let options = SearchOptions {
        case_sensitive,
        wrap: false,
    };
    let needle = Needle::Text("a".into())
        .prepare(Encoding::Utf16Le, &options)
        .unwrap();
    let cancel = CancelToken::new();
    let worker_cancel = cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = if backward {
            find_prev(&doc, &needle, doc.len(), &options, &worker_cancel)
        } else {
            find_next(&doc, &needle, 0, &options, &worker_cancel)
        };
        let _ = tx.send(result.is_ok());
    });
    if rx.recv_timeout(patience).is_ok() {
        return true;
    }
    cancel.cancel();
    rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok()
}

/// `00 61` repeated (UTF-16BE text read as UTF-16LE): every candidate for "a" is misaligned.
fn misaligned() -> Vec<u8> {
    [0x00, 0x61].repeat(1 << 19)
}

#[test]
#[ignore = "BUG: UTF-16 backward search is quadratic on misaligned matches and ignores cancel"]
fn utf16_backward_search_over_misaligned_matches_finishes_or_cancels() {
    let patience = std::time::Duration::from_secs(5);
    assert!(returns_in_time(misaligned(), true, true, patience));
}

#[test]
#[ignore = "BUG: UTF-16 search panics (slice out of range) on an empty regex match at an odd end"]
fn utf16_regex_matching_empty_at_odd_end_does_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("odd.bin");
    std::fs::write(&path, b"abc").unwrap();
    let doc = Document::open(&path).unwrap();
    let options = SearchOptions::strict();
    let needle = Needle::Regex("$".into())
        .prepare(Encoding::Utf16Le, &options)
        .unwrap();
    let _ = find_next(&doc, &needle, 0, &options, &CancelToken::new());
}

#[test]
#[ignore = "BUG: backward regex search loops forever (ignoring cancel) on an empty match, e.g. `$`"]
fn backward_search_for_a_regex_matching_empty_returns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.txt");
    std::fs::write(&path, b"one\ntwo\n").unwrap();
    let doc = Document::open(&path).unwrap();
    let options = SearchOptions::strict();
    let needle = Needle::Regex("$".into())
        .prepare(Encoding::Utf8, &options)
        .unwrap();
    let cancel = CancelToken::new();
    let worker_cancel = cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    // Left spinning if the bug is present; the test process exit ends it.
    std::thread::spawn(move || {
        let _ = tx.send(find_prev(&doc, &needle, 4, &options, &worker_cancel).is_ok());
    });
    let patience = std::time::Duration::from_secs(3);
    if rx.recv_timeout(patience).is_err() {
        cancel.cancel();
        assert!(
            rx.recv_timeout(patience).is_ok(),
            "hangs, even when cancelled"
        );
    }
}

#[test]
#[ignore = "BUG: backward search skips overlapping occurrences (finds 1, not 2, for \"aa\" in \"xaaa\")"]
fn backward_search_finds_the_last_overlapping_occurrence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.txt");
    std::fs::write(&path, b"xaaa").unwrap();
    let doc = Document::open(&path).unwrap();
    let options = SearchOptions::strict();
    let needle = Needle::Text("aa".into())
        .prepare(Encoding::Utf8, &options)
        .unwrap();
    let found = find_prev(&doc, &needle, 4, &options, &CancelToken::new()).unwrap();
    assert_eq!(found.map(|m| m.offset), Some(2));
}

#[test]
#[ignore = "BUG: UTF-16 case-insensitive forward search is quadratic on misaligned matches"]
fn utf16_forward_search_over_misaligned_matches_finishes_or_cancels() {
    let patience = std::time::Duration::from_secs(5);
    assert!(returns_in_time(misaligned(), false, false, patience));
}
