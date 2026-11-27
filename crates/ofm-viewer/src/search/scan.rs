//! The windowed scan loops behind [`find_next`](super::find_next) and
//! [`find_prev`](super::find_prev).
//!
//! Both directions cut the document into windows of [`SEARCH_CHUNK`] possible match *starts*
//! (the core), plus margins so matches can be recognised. Every loop checks the cancel token on
//! each step and strictly advances: the window position moves by a whole core, and within a
//! window every candidate start is further along than the one before. Reads are `pread`-based
//! and a window never holds more than the core, the margins and the needle.

use memchr::memmem::{Finder, FinderRev};
use ofm_core::CancelToken;

use super::{MIN_OVERLAP, Match, PreparedKind, PreparedNeedle, SEARCH_CHUNK, SearchError};
use crate::document::Document;

/// Bytes read before a window so `^` and `\b` see what really precedes its first byte.
const CONTEXT: u64 = 4;

const CHUNK: u64 = SEARCH_CHUNK as u64;

/// How far past its start a match may need to be read.
fn overlap_for(needle: &PreparedNeedle) -> u64 {
    let n = match &needle.kind {
        PreparedKind::Bytes(vs) => vs.iter().map(Vec::len).max().unwrap_or(1).saturating_sub(1),
        PreparedKind::Regex(_) => MIN_OVERLAP,
    };
    n.max(1) as u64
}

fn check(cancel: &CancelToken) -> Result<(), SearchError> {
    if cancel.is_cancelled() {
        return Err(SearchError::Cancelled);
    }
    Ok(())
}

/// Read `[start, end)`; shorter only if the file has shrunk since it was opened.
fn read_window(doc: &Document, start: u64, end: u64) -> Result<Vec<u8>, SearchError> {
    let mut buf = vec![0u8; end.saturating_sub(start) as usize];
    let mut got = 0;
    while got < buf.len() {
        let n = doc.read_at(start + got as u64, &mut buf[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    buf.truncate(got);
    Ok(buf)
}

/// One window: its bytes and the absolute offset of the first one.
struct Window {
    buf: Vec<u8>,
    base: u64,
}

impl Window {
    /// The match at `rel`, if it honours the needle's code-unit alignment.
    fn aligned(&self, needle: &PreparedNeedle, rel: usize, len: usize) -> Option<Match> {
        let offset = self.base + rel as u64;
        offset
            .is_multiple_of(needle.unit_align as u64)
            .then_some(Match { offset, len })
    }
}

/// First match with `from <= start < limit` (an empty match at the very end counts, provided
/// `from` lies before the end).
pub(super) fn forward(
    doc: &Document,
    needle: &PreparedNeedle,
    from: u64,
    limit: u64,
    cancel: &CancelToken,
) -> Result<Option<Match>, SearchError> {
    let overlap = overlap_for(needle);
    let len = doc.len();
    // A needle that cannot match need not read the file.
    let mut pos = if needle.never_matches() { len } else { from };
    while pos < len.min(limit) {
        check(cancel)?;
        let base = pos.saturating_sub(CONTEXT);
        let end = pos.saturating_add(CHUNK + overlap).min(len);
        let window = Window {
            buf: read_window(doc, base, end)?,
            base,
        };
        let reached = base + window.buf.len() as u64;
        // The last window (end of document, or of a file that shrank) owns all its starts; any
        // other leaves the starts in its overlap to the next one.
        let last = end >= len || reached < end;
        let stop = if last { limit } else { limit.min(pos + CHUNK) };
        let first = (pos - base) as usize;
        if first <= window.buf.len()
            && let Some(m) = first_in(&window, needle, first, stop, cancel)?
        {
            return Ok(Some(m));
        }
        if last {
            break;
        }
        pos += CHUNK;
    }
    Ok(None)
}

/// First aligned match in `window` starting at index >= `first` and at an offset < `stop`.
fn first_in(
    window: &Window,
    needle: &PreparedNeedle,
    first: usize,
    stop: u64,
    cancel: &CancelToken,
) -> Result<Option<Match>, SearchError> {
    let buf = &window.buf[..];
    match &needle.kind {
        PreparedKind::Bytes(variants) => {
            // One cursor per case variant: only the variant whose candidate was rejected searches
            // again, so a variant that never occurs scans the window just once.
            let finders: Vec<Finder<'_>> = variants.iter().map(Finder::new).collect();
            let seek = |i: usize, at: usize| -> Option<usize> {
                finders[i].find(buf.get(at..)?).map(|o| at + o)
            };
            let mut next: Vec<Option<usize>> = (0..finders.len()).map(|i| seek(i, first)).collect();
            loop {
                check(cancel)?;
                let nearest = next
                    .iter()
                    .enumerate()
                    .filter_map(|(i, n)| n.map(|rel| (rel, i)))
                    .min();
                let Some((rel, i)) = nearest else {
                    return Ok(None);
                };
                if window.base + rel as u64 >= stop {
                    return Ok(None);
                }
                if let Some(m) = window.aligned(needle, rel, variants[i].len()) {
                    return Ok(Some(m));
                }
                next[i] = seek(i, rel + 1);
            }
        }
        PreparedKind::Regex(re) => {
            let mut at = first;
            // A regex can match empty at `buf.len()`, but never start beyond it.
            while at <= buf.len() {
                check(cancel)?;
                let Some(found) = re.find_at(buf, at) else {
                    break;
                };
                if window.base + found.start() as u64 >= stop {
                    break;
                }
                if let Some(m) = window.aligned(needle, found.start(), found.len()) {
                    return Ok(Some(m));
                }
                at = found.start() + 1;
            }
            Ok(None)
        }
    }
}

/// Last match with `lo <= start < hi`.
pub(super) fn backward(
    doc: &Document,
    needle: &PreparedNeedle,
    lo: u64,
    hi: u64,
    cancel: &CancelToken,
) -> Result<Option<Match>, SearchError> {
    let overlap = overlap_for(needle);
    // Regex matches are found left to right without overlapping each other, so start ahead of
    // the core to fall into step before reaching it. Literals need no such lead.
    let lead = match needle.kind {
        PreparedKind::Bytes(_) => 0,
        PreparedKind::Regex(_) => MIN_OVERLAP as u64,
    };
    let mut end = if needle.never_matches() { lo } else { hi };
    while end > lo {
        check(cancel)?;
        let core = end.saturating_sub(CHUNK).max(lo);
        let sync = core.saturating_sub(lead);
        let base = sync.saturating_sub(CONTEXT);
        let window = Window {
            buf: read_window(doc, base, end.saturating_add(overlap).min(doc.len()))?,
            base,
        };
        let span = Span {
            sync: (sync - base) as usize,
            core: (core - base) as usize,
            stop: (end - base) as usize,
        };
        if let Some(m) = last_in(&window, needle, &span, cancel)? {
            return Ok(Some(m));
        }
        end = core;
    }
    Ok(None)
}

/// Window indices of a backward step: a regex scan begins at `sync`; matches must start in
/// `core..stop`.
struct Span {
    sync: usize,
    core: usize,
    stop: usize,
}

/// Last aligned match in `window` within `span`.
fn last_in(
    window: &Window,
    needle: &PreparedNeedle,
    span: &Span,
    cancel: &CancelToken,
) -> Result<Option<Match>, SearchError> {
    let buf = &window.buf[..];
    match &needle.kind {
        PreparedKind::Bytes(variants) => {
            let finders: Vec<FinderRev<'_>> = variants.iter().map(FinderRev::new).collect();
            // Last occurrence of variant `i` starting before `below`, overlapping ones included.
            let seek = |i: usize, below: usize| -> Option<usize> {
                let cut = below.checked_sub(1)?.saturating_add(variants[i].len());
                finders[i].rfind(&buf[..cut.min(buf.len())])
            };
            let mut next: Vec<Option<usize>> =
                (0..finders.len()).map(|i| seek(i, span.stop)).collect();
            loop {
                check(cancel)?;
                let nearest = next
                    .iter()
                    .enumerate()
                    .filter_map(|(i, n)| n.map(|rel| (rel, i)))
                    .max();
                let Some((rel, i)) = nearest else {
                    return Ok(None);
                };
                if rel < span.core {
                    return Ok(None);
                }
                if let Some(m) = window.aligned(needle, rel, variants[i].len()) {
                    return Ok(Some(m));
                }
                next[i] = seek(i, rel);
            }
        }
        PreparedKind::Regex(re) => {
            let mut at = span.sync;
            let mut last = None;
            while at <= buf.len() {
                check(cancel)?;
                let Some(found) = re.find_at(buf, at) else {
                    break;
                };
                if found.start() >= span.stop {
                    break;
                }
                match window.aligned(needle, found.start(), found.len()) {
                    Some(m) => {
                        if found.start() >= span.core {
                            last = Some(m);
                        }
                        // Step over the match; over one byte more if it was empty.
                        at = found.end() + usize::from(found.is_empty());
                    }
                    None => at = found.start() + 1,
                }
            }
            Ok(last)
        }
    }
}
