//! Seeded mutation fuzzer for the robustness suites (T9.3, `docs/ROBUSTNESS.md`). No nightly or
//! external fuzzer needed.
//!
//! A suite gives [`run`] a set of valid seed inputs, a mutator, an optional fix-up (repairs
//! checksums so mutations reach the parser instead of being rejected up front) and an `exec`
//! closure that drives the code under test and returns an *outcome class*. Inputs producing a new
//! class are added to the corpus (a cheap substitute for coverage feedback).
//!
//! Detected:
//! - any panic, including ones swallowed by `catch_unwind` (recorded by a panic hook);
//! - hangs (a watchdog aborts the process; the input is on disk as `<name>.current`);
//! - slow cases and excessive heap growth (needs [`TrackingAlloc`] as the global allocator).
//!
//! Environment: `OFM_FUZZ_SECS` = run each suite for this long (unset: the quick fixed iteration
//! count, deterministic); `OFM_FUZZ_SEED`; `OFM_FUZZ_DIR` = where inputs and findings are saved.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Print past libtest's output capture (which loses messages when the process aborts).
macro_rules! say {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

// ---------------------------------------------------------------- allocator

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// Total live heap above which allocations fail (a decompression bomb must not take the machine
/// down; the failed allocation aborts the test process and the input is on disk).
const HARD_CAP: usize = 2 << 30;

/// Global allocator that tracks live/peak heap size:
/// `#[global_allocator] static A: TrackingAlloc = TrackingAlloc;`
pub struct TrackingAlloc;

fn grow(by: usize) -> bool {
    let now = LIVE.fetch_add(by, Ordering::Relaxed).saturating_add(by);
    if now > HARD_CAP {
        LIVE.fetch_sub(by, Ordering::Relaxed);
        let _ = std::io::stderr().write_all(b"\nFUZZ: heap hard cap exceeded\n");
        return false;
    }
    PEAK.fetch_max(now, Ordering::Relaxed);
    true
}

// SAFETY: every method forwards to `System` with the caller's layout; the extra work is atomic
// bookkeeping, and returning null on the cap is allowed by the `GlobalAlloc` contract.
unsafe impl GlobalAlloc for TrackingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !grow(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: same layout as given.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !grow(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: same layout as given.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: pointer and layout come from this allocator, i.e. from `System`.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() {
            if !grow(new_size - layout.size()) {
                return std::ptr::null_mut();
            }
        } else {
            LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        // SAFETY: pointer and layout come from `System`; `new_size` is the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

// ---------------------------------------------------------------- rng and mutation

/// Small deterministic RNG (splitmix64).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// Seeded generator.
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    /// Next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in `0..n` (0 when `n == 0`).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
    /// True with probability `pct` percent.
    pub fn chance(&mut self, pct: usize) -> bool {
        self.below(100) < pct
    }
    /// A random element of a non-empty slice.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    /// `0..=max` random bytes.
    pub fn bytes(&mut self, max: usize) -> Vec<u8> {
        let n = self.below(max + 1);
        (0..n).map(|_| self.next_u64() as u8).collect()
    }
    /// A string of `0..=max` tokens drawn from `alphabet`.
    pub fn tokens(&mut self, alphabet: &[&str], max: usize) -> String {
        let n = self.below(max + 1);
        (0..n).map(|_| *self.pick(alphabet)).collect()
    }
}

const INTERESTING: [u64; 16] = [
    0,
    1,
    2,
    0x7F,
    0x80,
    0xFF,
    0x100,
    0x7FFF,
    0xFFFF,
    0x7FFF_FFFF,
    0x8000_0000,
    0xFFFF_FFFF,
    0x1_0000_0000,
    0x7FFF_FFFF_FFFF_FFFF,
    0xFFFF_FFFF_FFFF_FFF0,
    u64::MAX,
];

/// Inputs never grow beyond this through mutation.
const MAX_INPUT: usize = 300_000;

/// Apply 1..=8 random edits to `data`. `donor` supplies splice material, `dict` format tokens.
pub fn mutate(rng: &mut Rng, data: &mut Vec<u8>, donor: &[u8], dict: &[&[u8]]) {
    let rounds = 1 << rng.below(4);
    for _ in 0..rounds {
        if data.is_empty() {
            data.extend(rng.bytes(32));
            continue;
        }
        let at = rng.below(data.len());
        let scale = 1 << rng.below(10);
        let span = 1 + rng.below(scale);
        let end = (at + span).min(data.len());
        match rng.below(12) {
            0 => data[at] ^= 1 << rng.below(8),
            1 => data[at] = rng.next_u64() as u8,
            2 => {
                let width = 1 << rng.below(4);
                let value = *rng.pick(&INTERESTING);
                let bytes = if rng.chance(80) {
                    value.to_le_bytes()
                } else {
                    value.to_be_bytes()
                };
                for (d, s) in data[at..].iter_mut().zip(bytes.iter().take(width)) {
                    *d = *s;
                }
            }
            3 => {
                // Small arithmetic on one byte (lengths, counts, ids).
                let delta = rng.below(33) as u8;
                data[at] = data[at].wrapping_add(delta).wrapping_sub(16);
            }
            4 => {
                data.drain(at..end);
            }
            5 => {
                let chunk = data[at..end].to_vec();
                let to = rng.below(data.len() + 1);
                data.splice(to..to, chunk);
            }
            6 => {
                let chunk = rng.bytes(span.min(64));
                data.splice(at..at, chunk);
            }
            7 => data.truncate(at),
            8 => {
                if !donor.is_empty() {
                    let from = rng.below(donor.len());
                    let to = (from + span).min(donor.len());
                    let replace_to = if rng.chance(50) { end } else { at };
                    data.splice(at..replace_to, donor[from..to].iter().copied());
                }
            }
            9 | 10 => {
                if !dict.is_empty() {
                    let token = *rng.pick(dict);
                    let replace_to = if rng.chance(50) {
                        (at + token.len()).min(data.len())
                    } else {
                        at
                    };
                    data.splice(at..replace_to, token.iter().copied());
                }
            }
            _ => {
                let fill = *rng.pick(&[0u8, 0xFF, b' ', b'0', b'9']);
                data[at..end].fill(fill);
            }
        }
        data.truncate(MAX_INPUT);
    }
}

// ---------------------------------------------------------------- runner

/// Settings of one fuzz suite.
pub struct Suite {
    /// Short name (used for files).
    pub name: &'static str,
    /// Valid inputs to start from (also executed unmodified first).
    pub seeds: Vec<Vec<u8>>,
    /// Iterations of the quick (default) run.
    pub quick_iters: u64,
    /// A case slower than this is a finding.
    pub slow: Duration,
    /// A case stuck longer than this aborts the process.
    pub hang: Duration,
    /// Peak heap growth of one case above this is a finding.
    pub mem_limit: usize,
}

impl Suite {
    /// Suite with the default thresholds.
    pub fn new(name: &'static str, seeds: Vec<Vec<u8>>, quick_iters: u64) -> Self {
        Suite {
            name,
            seeds,
            quick_iters,
            slow: Duration::from_secs(10),
            hang: Duration::from_secs(60),
            mem_limit: 600 << 20,
        }
    }
}

/// Result of a run.
#[derive(Debug)]
pub struct Report {
    /// Suite name.
    pub name: &'static str,
    /// Seed used.
    pub seed: u64,
    /// Cases executed.
    pub iterations: u64,
    /// Wall time.
    pub elapsed: Duration,
    /// Outcome class -> times seen.
    pub classes: BTreeMap<String, u64>,
    /// Distinct problems, each with the saved input.
    pub findings: BTreeMap<String, PathBuf>,
    /// Slowest case.
    pub max_case: Duration,
    /// Largest peak heap growth of one case.
    pub max_peak: usize,
}

impl Report {
    /// Panic with the findings, if any.
    #[track_caller]
    pub fn assert_clean(&self) {
        assert!(
            self.findings.is_empty(),
            "{} (seed {}): {} finding(s):\n{}",
            self.name,
            self.seed,
            self.findings.len(),
            self.findings
                .iter()
                .map(|(k, v)| format!("  {k}\n    input: {}", v.display()))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

/// Where inputs and findings are written (`OFM_FUZZ_DIR`, else `<tmp>/ofm-fuzz-<pid>`).
pub fn work_dir() -> PathBuf {
    let dir = std::env::var_os("OFM_FUZZ_DIR").map_or_else(
        || std::env::temp_dir().join(format!("ofm-fuzz-{}", std::process::id())),
        PathBuf::from,
    );
    std::fs::create_dir_all(&dir).expect("create fuzz dir");
    dir
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// Panic hooks and allocator counters are process-wide: one suite at a time per test binary.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

struct Watchdog {
    case_start_ms: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    base: Instant,
}

impl Watchdog {
    fn start(name: &'static str, current: PathBuf, hang: Duration) -> Self {
        let case_start_ms = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let base = Instant::now();
        let (s, st) = (case_start_ms.clone(), stop.clone());
        std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
                let started = s.load(Ordering::Relaxed);
                let now = base.elapsed().as_millis() as u64;
                if started != 0 && now.saturating_sub(started) > hang.as_millis() as u64 {
                    say!(
                        "\nFUZZ {name}: HANG (> {hang:?}), input: {}",
                        current.display()
                    );
                    std::process::abort();
                }
            }
        });
        Watchdog {
            case_start_ms,
            stop,
            base,
        }
    }
    fn enter(&self) {
        self.case_start_ms.store(
            (self.base.elapsed().as_millis() as u64).max(1),
            Ordering::Relaxed,
        );
    }
    fn leave(&self) {
        self.case_start_ms.store(0, Ordering::Relaxed);
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Collapse digits and long tails so that classes stay few.
fn normalize(class: &str) -> String {
    let mut out = String::new();
    for c in class.chars().take(140) {
        if c.is_ascii_digit() {
            if !out.ends_with('#') {
                out.push('#');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Fuzz one target. `finalize` turns a corpus-level candidate into the bytes to execute (fix up
/// checksums, compress); the corpus keeps candidates.
pub fn run(
    suite: Suite,
    mut mutator: impl FnMut(&mut Rng, &mut Vec<u8>, &[u8]),
    mut finalize: impl FnMut(&mut Rng, &[u8]) -> Vec<u8>,
    mut exec: impl FnMut(&[u8], &mut Rng) -> String,
) -> Report {
    let _serial = serial();
    let secs = env_u64("OFM_FUZZ_SECS");
    let seed = env_u64("OFM_FUZZ_SEED").unwrap_or(0x0F11_E5EE_D001);
    let dir = work_dir();
    let current = dir.join(format!("{}.current", suite.name));

    let panics: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let sink = panics.clone();
    let printed: Mutex<Vec<String>> = Mutex::default();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        if let Ok(mut seen) = printed.lock()
            && seen.len() < 200
            && !seen.contains(&location)
        {
            // Print at once: a panic that cannot unwind aborts before the runner reports it.
            let _ = writeln!(std::io::stderr(), "FUZZ panic at {location}: {message}");
            seen.push(location.clone());
        }
        if let Ok(mut v) = sink.lock()
            && v.len() < 64
        {
            v.push((location, message));
        }
    }));

    let watchdog = Watchdog::start(suite.name, current.clone(), suite.hang);
    let mut rng = Rng::new(seed);
    let mut corpus = suite.seeds.clone();
    if corpus.is_empty() {
        corpus.push(Vec::new());
    }
    let seed_count = corpus.len();
    let mut report = Report {
        name: suite.name,
        seed,
        iterations: 0,
        elapsed: Duration::ZERO,
        classes: BTreeMap::new(),
        findings: BTreeMap::new(),
        max_case: Duration::ZERO,
        max_peak: 0,
    };
    let start = Instant::now();
    let mut last_log = Instant::now();
    loop {
        let i = report.iterations;
        match secs {
            Some(s) if start.elapsed() >= Duration::from_secs(s) => break,
            None if i >= suite.quick_iters.max(seed_count as u64) => break,
            _ => {}
        }
        // Seeds first, unmodified; then mutants of a random corpus member.
        let candidate = if (i as usize) < seed_count {
            corpus[i as usize].clone()
        } else {
            // Favour the original seeds: deeply mutated entries mostly fail early.
            let from = if rng.chance(50) {
                seed_count
            } else {
                corpus.len()
            };
            let mut c = corpus[rng.below(from)].clone();
            let donor = &corpus[rng.below(corpus.len())];
            mutator(&mut rng, &mut c, donor);
            c
        };
        let input = finalize(&mut rng, &candidate);
        std::fs::write(&current, &input).expect("save current input");

        let baseline = LIVE.load(Ordering::Relaxed);
        PEAK.store(baseline, Ordering::Relaxed);
        let case_rng_seed = rng.next_u64();
        watchdog.enter();
        let t = Instant::now();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            exec(&input, &mut Rng::new(case_rng_seed))
        }));
        let took = t.elapsed();
        watchdog.leave();
        let peak = PEAK.load(Ordering::Relaxed).saturating_sub(baseline);

        report.iterations += 1;
        report.max_case = report.max_case.max(took);
        report.max_peak = report.max_peak.max(peak);

        let mut problems = Vec::new();
        let swallowed = outcome.is_ok();
        for (location, message) in panics.lock().map(|mut v| std::mem::take(&mut *v)).unwrap() {
            let kind = if swallowed { "caught panic" } else { "PANIC" };
            let short: String = message.chars().take(160).collect();
            problems.push((format!("{kind} at {location}"), short));
        }
        if took > suite.slow {
            problems.push(("slow case".to_owned(), format!("{took:?}")));
        }
        if peak > suite.mem_limit {
            problems.push(("heap growth".to_owned(), format!("{} MiB", peak >> 20)));
        }
        for (key, detail) in problems {
            if report.findings.keys().any(|k| k.starts_with(&key)) {
                continue;
            }
            let file = dir.join(format!(
                "{}-finding-{}.bin",
                suite.name,
                report.findings.len()
            ));
            std::fs::write(&file, &input).expect("save finding");
            say!(
                "FUZZ {}: {key}: {detail} (iteration {i}, input {})",
                suite.name,
                file.display()
            );
            report.findings.insert(format!("{key}: {detail}"), file);
        }
        if let Ok(class) = outcome {
            let class = normalize(&class);
            let fresh = !report.classes.contains_key(&class);
            if fresh && report.classes.len() >= 2000 {
                continue;
            }
            *report.classes.entry(class).or_insert(0) += 1;
            if fresh && corpus.len() < 600 && candidate.len() <= 64 * 1024 {
                corpus.push(candidate);
            }
        }
        if secs.is_some() && last_log.elapsed() > Duration::from_secs(60) {
            last_log = Instant::now();
            say!(
                "FUZZ {}: {:?} {} cases, {} classes, {} findings",
                suite.name,
                start.elapsed(),
                report.iterations,
                report.classes.len(),
                report.findings.len()
            );
        }
    }
    report.elapsed = start.elapsed();
    drop(watchdog);
    std::panic::set_hook(previous);
    let _ = std::fs::remove_file(&current);
    say!(
        "FUZZ-SUMMARY {} seed={} cases={} secs={:.1} classes={} findings={} max_case={:?} max_peak_mib={}",
        report.name,
        report.seed,
        report.iterations,
        report.elapsed.as_secs_f64(),
        report.classes.len(),
        report.findings.len(),
        report.max_case,
        report.max_peak >> 20
    );
    if std::env::var_os("OFM_FUZZ_CLASSES").is_some() {
        for (class, n) in &report.classes {
            say!("FUZZ-CLASS {} {n:>8}  {class}", report.name);
        }
    }
    report
}

/// `OFM_FUZZ_REPLAY=<file>`: the input to run alone in a suite's `replay` test.
pub fn replay_input() -> Option<Vec<u8>> {
    let path = std::env::var_os("OFM_FUZZ_REPLAY")?;
    Some(std::fs::read(path).expect("read replay input"))
}

/// Write `bytes` to `path`, replacing it.
pub fn put(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).expect("write fuzz input");
}
