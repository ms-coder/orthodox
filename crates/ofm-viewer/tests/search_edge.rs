//! Search depth tests complementing `edge_cases.rs` (task T5.3a, spec F21):
//! very long needles straddling the 1 MiB search window, and wrap-around /
//! from-past-EOF semantics. Everything else search-related lives in
//! `edge_cases.rs` and `property.rs` — not duplicated here.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use ofm_core::CancelToken;
use ofm_viewer::search::{Needle, PreparedNeedle, SEARCH_CHUNK, SearchError, SearchOptions};
use ofm_viewer::{Document, Encoding, find_next, find_prev};

fn doc_with(data: &[u8]) -> (tempfile::TempDir, Document) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("search-edge.bin");
    std::fs::write(&p, data).unwrap();
    (dir, Document::open(&p).unwrap())
}

fn prep(needle: Needle, opts: &SearchOptions) -> PreparedNeedle {
    needle.prepare(Encoding::Utf8, opts).unwrap()
}

fn no_cancel() -> CancelToken {
    CancelToken::new()
}

#[test]
fn long_needle_straddling_search_chunk_boundary() {
    // SEARCH_CHUNK is 1 MiB; a 400-byte needle starting 200 bytes before the boundary
    // spans it. The overlap guarantees boundary-spanning matches for needles up to
    // overlap length — exercise text, hex and regex needles, forward and backward.
    let needle: Vec<u8> = {
        let mut v = b"STRADDLE[".to_vec();
        v.extend(std::iter::repeat_n(b'~', 382));
        v.push(b']');
        v
    };
    assert_eq!(needle.len(), 392);
    let start = SEARCH_CHUNK - 200;
    let mut data = vec![b'x'; SEARCH_CHUNK * 2];
    data[start..start + needle.len()].copy_from_slice(&needle);
    let (_d, doc) = doc_with(&data);

    let text = String::from_utf8(needle.clone()).unwrap();
    let strict = SearchOptions::strict();

    // Text needle (forward + backward).
    let n = prep(Needle::Text(text.clone()), &strict);
    let m = find_next(&doc, &n, 0, &strict, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, start as u64);
    assert_eq!(m.len, needle.len());
    let m = find_prev(&doc, &n, doc.len(), &strict, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, start as u64);

    // Hex needle.
    let n = prep(Needle::Hex(needle.clone()), &strict);
    let m = find_next(&doc, &n, 0, &strict, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, start as u64);

    // Regex needle matching the same 392 bytes (~{382} quantifier spans the boundary).
    let pat = "STRADDLE\\[~{382}\\]".to_string();
    let n = prep(Needle::Regex(pat), &strict);
    let m = find_next(&doc, &n, 0, &strict, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, start as u64);
    assert_eq!(m.len, needle.len());
    let m = find_prev(&doc, &n, doc.len(), &strict, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, start as u64);

    // A search starting one byte inside the match must not re-report it.
    assert!(
        find_next(&doc, &n, start as u64 + 1, &strict, &no_cancel())
            .unwrap()
            .is_none()
    );
}

#[test]
fn from_beyond_eof_and_wrap_semantics() {
    let (_d, doc) = doc_with(b"ab cd ab");
    let n = prep(Needle::Text("ab".into()), &SearchOptions::strict());
    let wrap = SearchOptions {
        case_sensitive: true,
        wrap: true,
    };
    // Forward with wrap from past the last occurrence restarts at the top.
    let m = find_next(&doc, &n, u64::MAX, &wrap, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, 0);
    // Without wrap: nothing at/after EOF.
    assert!(
        find_next(&doc, &n, u64::MAX, &SearchOptions::strict(), &no_cancel())
            .unwrap()
            .is_none()
    );
    // Backward with wrap from 0 wraps to the bottom (last match).
    let m = find_prev(&doc, &n, 0, &wrap, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, 6);
    // Forward from the exact start of a match finds it (offset >= from is inclusive).
    let m = find_next(&doc, &n, 6, &SearchOptions::strict(), &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, 6);
    // Backward from the exact start of a match skips it.
    let m = find_prev(&doc, &n, 6, &SearchOptions::strict(), &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, 0);
}

#[test]
fn empty_needle_and_invalid_regex_are_errors_not_panics() {
    // Integration-level guard: the same errors the unit tests assert, through the
    // public path and across all needle kinds.
    let opts = SearchOptions::strict();
    for needle in [
        Needle::Text(String::new()),
        Needle::Hex(Vec::new()),
        Needle::Regex(String::new()),
    ] {
        let err = needle.prepare(Encoding::Utf8, &opts).unwrap_err();
        assert!(matches!(err, SearchError::EmptyNeedle), "{err}");
    }
    for bad in ["(unclosed", "[a-", "*star"] {
        let res = Needle::Regex(bad.into()).prepare(Encoding::Utf8, &opts);
        assert!(matches!(res, Err(SearchError::Regex(_))), "pattern {bad:?}");
    }
}

#[test]
fn backward_finds_overlapping_occurrences_across_window_boundaries() {
    let (_d, doc) = doc_with(&vec![b'a'; 2 * SEARCH_CHUNK + 10]);
    let strict = SearchOptions::strict();
    let n = prep(Needle::Text("aaaa".into()), &strict);
    let last_start = doc.len() - 4;
    for from in [
        2,
        SEARCH_CHUNK as u64 - 1,
        SEARCH_CHUNK as u64 + 12,
        doc.len(),
    ] {
        let m = find_prev(&doc, &n, from, &strict, &no_cancel())
            .unwrap()
            .unwrap();
        assert_eq!(m.offset, (from - 1).min(last_start), "from {from}");
    }
}

#[test]
fn anchors_see_the_bytes_before_a_window_or_start_offset() {
    let (_d, doc) = doc_with(&vec![b'x'; 2 * SEARCH_CHUNK + 10]);
    let strict = SearchOptions::strict();
    for pattern in ["^x", "\\bx"] {
        let n = prep(Needle::Regex(pattern.into()), &strict);
        // Neither the start offset nor a window start is the start of the text or of a word.
        let next = find_next(&doc, &n, 1, &strict, &no_cancel()).unwrap();
        assert_eq!(next, None, "{pattern}");
        let prev = find_prev(&doc, &n, doc.len(), &strict, &no_cancel()).unwrap();
        assert_eq!(prev.map(|m| m.offset), Some(0), "{pattern}");
    }
}

#[test]
fn backward_regex_run_longer_than_a_window_is_found_at_its_start() {
    let mut data = vec![b'a'; 3 * SEARCH_CHUNK];
    data[0] = b'b';
    let (_d, doc) = doc_with(&data);
    let strict = SearchOptions::strict();
    let n = prep(Needle::Regex("a+".into()), &strict);
    let m = find_prev(&doc, &n, doc.len(), &strict, &no_cancel())
        .unwrap()
        .unwrap();
    assert_eq!(m.offset, 1);
}

#[test]
fn backward_empty_regex_matches_progress_and_cancel() {
    let (_d, doc) = doc_with(b"one\ntwo\n");
    let strict = SearchOptions::strict();
    let n = prep(Needle::Regex("(?m)$".into()), &strict);
    let mut from = doc.len();
    let mut seen = Vec::new();
    while let Some(m) = find_prev(&doc, &n, from, &strict, &no_cancel()).unwrap() {
        assert!(m.offset < from);
        seen.push(m.offset);
        from = m.offset;
    }
    assert_eq!(seen, [7, 3]);
    // Repeating "next" on the only hit, an empty match at the end, finds it again by wrapping.
    let end = prep(Needle::Regex("$".into()), &strict);
    let wrap = SearchOptions {
        case_sensitive: true,
        wrap: true,
    };
    for from in [0, doc.len(), u64::MAX] {
        let m = find_next(&doc, &end, from, &wrap, &no_cancel()).unwrap();
        assert_eq!(m.map(|m| m.offset), Some(doc.len()), "from {from}");
    }
    let cancel = CancelToken::new();
    cancel.cancel();
    let err = find_prev(&doc, &n, doc.len(), &strict, &cancel).unwrap_err();
    assert!(matches!(err, SearchError::Cancelled));
}

/// Offsets of the first hit searching forward and the last one searching backward.
fn first_and_last(
    doc: &Document,
    text: &str,
    encoding: Encoding,
    opts: &SearchOptions,
) -> (Option<u64>, Option<u64>) {
    let n = Needle::Text(text.into()).prepare(encoding, opts).unwrap();
    let next = find_next(doc, &n, 0, opts, &no_cancel()).unwrap();
    let prev = find_prev(doc, &n, doc.len(), opts, &no_cancel()).unwrap();
    (next.map(|m| m.offset), prev.map(|m| m.offset))
}

#[test]
fn utf16_case_folding_changes_characters_not_bytes() {
    let folded = SearchOptions::default();
    for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
        let doc = |text: &str| {
            let bytes: Vec<u8> = text
                .encode_utf16()
                .flat_map(|u| match encoding {
                    Encoding::Utf16Be => u.to_be_bytes(),
                    _ => u.to_le_bytes(),
                })
                .collect();
            doc_with(&bytes)
        };
        // U+0141 and U+0161 differ by 0x20 in one byte: not a case pair.
        let (_d, other) = doc("\u{161}\u{161}");
        let found = first_and_last(&other, "\u{141}", encoding, &folded);
        assert_eq!(found, (None, None), "{encoding:?}");
        // ASCII letters still fold, next to a character that stays as it is.
        let (_d, upper) = doc("-\u{141}AW \u{141}aw");
        let found = first_and_last(&upper, "\u{141}aw", encoding, &folded);
        assert_eq!(found, (Some(2), Some(10)), "{encoding:?}");
    }
}

#[test]
fn text_a_legacy_encoding_cannot_express_matches_nothing() {
    // The encoder would otherwise substitute an HTML character reference and search for that.
    let (_d, doc) = doc_with(b"&#26085; a&#26085; A&#26085;");
    for encoding in [
        Encoding::Windows1251,
        Encoding::Ibm866,
        Encoding::Koi8R,
        Encoding::Iso8859_1,
    ] {
        for case_sensitive in [true, false] {
            for wrap in [true, false] {
                let opts = SearchOptions {
                    case_sensitive,
                    wrap,
                };
                for text in ["\u{65e5}", "a\u{65e5}"] {
                    let found = first_and_last(&doc, text, encoding, &opts);
                    assert_eq!(found, (None, None), "{encoding:?} {text:?} {opts:?}");
                }
            }
        }
    }
}
