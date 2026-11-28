# Robustness (T9.3)

SPEC quality bar: no panics or hangs reachable from user input; archive and viewer parsers fuzzed
for 10 minutes each without a crash.

## Method

Seeded mutation fuzzing on stable Rust (`crates/ofm-testkit/src/fuzz.rs`): mutate valid inputs,
repair checksums where needed so mutations reach the parser, detect panics (including caught
ones), hangs (watchdog), slow cases and heap growth. Quick deterministic runs are part of the
normal tests. Long runs: `OFM_FUZZ_SECS=<per suite> cargo test --release -p <crate> --test <file>
-- --test-threads=1`, with overflow checks and debug assertions on. Failing inputs go to
`OFM_FUZZ_DIR`; replay with `OFM_FUZZ_REPLAY`.

## Long runs

| Target | Suites x seconds | Cases | Result |
|---|---|---|---|
| Archives (`ofm-vfs` fuzz_archive) | 9 x 200 s (30 min) | - | 0 findings after the decoder fix |
| Compressed tar after multi-stream support | 90 s per codec | - | 0 findings |
| Viewer (`ofm-viewer` fuzz_viewer) | 620 s | 87,739 | no panic or hang after the fixes |
| Config, keymap, state files, theme, user menu | 5 x 150 s | 238,118 | 1 finding (theme choice not saved) |
| Batch rename input, command line / OSC 7, mask, panelize | 4 x 180 s | 11,749,886 | 0 findings |

## Found and fixed

- bzip2: reading a damaged stream again after its error aborted the whole process. Decoders are
  now never called again after an error.
- Viewer search: UTF-16 empty regex match could panic; backward regex with an empty match looped
  forever; two quadratic UTF-16 searches ignored cancel; backward search missed overlapping hits.
- Mask matching: a very long character class made matching take seconds (100k characters: 8.8 s,
  now under 1 ms).

## Limits of what was tested

- The SPEC's 10 minutes is met per parser family (archives, viewer), not per archive format.
- The viewer run was made before two later small search fixes; the full archive run before
  multi-stream decoding and tar checksum verification (covered by the shorter run only for
  multi-stream).
- One regex call over about 1.1 MiB in the viewer cannot be cancelled. Regexes with `\b` are
  slow in debug builds (at most 0.7 s per call on 4 MiB in release).
