//! T9.3 robustness: mutation fuzzing of the text parsers that take user input in ofm-core: masks
//! (F10), panelize output (F27), the command line helpers and OSC 7 (F24). Quick by default;
//! `OFM_FUZZ_SECS=600` for the long run (see `docs/ROBUSTNESS.md`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use ofm_core::batch_rename::{load_undo_log, parse_edited, to_editor_text};
use ofm_core::cmdline::{
    HistoryRing, QuoteStyle, cd_command, cd_command_for, common_prefix, complete_in, osc7_encode,
    osc7_parse, osc7_to_path, parse_cd, parse_cd_target, shell_quote, shell_quote_bytes_for,
    shell_quote_for,
};
use ofm_core::mask::{Mask, MaskOpts, RenameMask};
use ofm_core::menu_expand::{ExpandCtx, expand, validate_template};
use ofm_core::panelize::{Delimiter, PanelizeEvent, PanelizeSpec, parse_paths, run_panelize};
use ofm_core::{CancelToken, KeyChord};
use ofm_testkit::fuzz::{self, Rng, Suite, TrackingAlloc};

#[global_allocator]
static ALLOC: TrackingAlloc = TrackingAlloc;

fn seeds(valid: &[&[u8]]) -> Vec<Vec<u8>> {
    valid.iter().map(|s| s.to_vec()).collect()
}

fn suite(
    name: &'static str,
    seeds: Vec<Vec<u8>>,
    quick: u64,
    dict: &'static [&'static [u8]],
    exec: impl FnMut(&[u8], &mut Rng) -> String,
) {
    let mut suite = Suite::new(name, seeds, quick);
    suite.mem_limit = 200 << 20;
    suite.slow = std::time::Duration::from_secs(5);
    fuzz::run(
        suite,
        |rng, data, donor| fuzz::mutate(rng, data, donor, dict),
        |_, c| c.to_vec(),
        exec,
    )
    .assert_clean();
}

// ---------------------------------------------------------------- masks

const MASK_DICT: &[&[u8]] = &[
    b"*",
    b"?",
    b"[",
    b"]",
    b"{",
    b"}",
    b",",
    b";",
    b"!",
    b"-",
    b"^",
    b"[!",
    b"[]",
    b"[a-z]",
    b"{a,b}",
    b"{{",
    b"}}",
    b"{a,b}{c,d}{e,f}{g,h}",
    b"**********",
    b"*a*a*a*a*a*a*a*a*b",
    b" ",
    b".",
    b"\xff",
    "é".as_bytes(),
    b"\\",
    b"\0",
    b"[z-a]",
    b"aaaaaaaaaaaaaaaaaaaaaaaa",
];

#[test]
fn fuzz_mask() {
    // The brace cases are decided by the expansion budget (64) within their first few hundred
    // bytes; the quick run takes a hundredth of the sizes so that a debug build stays fast.
    let shrink = if std::env::var_os("OFM_FUZZ_SECS").is_some() {
        1
    } else {
        100
    };
    let n = |count: usize| count / shrink;
    let long = "{".repeat(n(30_000)) + "a" + &"}".repeat(n(30_000));
    let many = "{a,b}".repeat(n(2_000));
    let wide = format!("{{{}}}", "x,".repeat(n(10_000)) + "y");
    let segments = "*.a;".repeat(n(5_000));
    let valid: &[&[u8]] = &[
        b"*.txt;*.md;!a*",
        b"*.{jpg,png,{gif,bmp}}\0photo.jpg",
        b"[a-z]?[!0-9][]]*\0ab1]x",
        b"*a*a*a*a*a*a*b\0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        b"backup_*.bak\0.bashrc",
        long.as_bytes(),
        many.as_bytes(),
        wide.as_bytes(),
        segments.as_bytes(),
    ];
    // Input = mask text, NUL, file name.
    suite("mask", seeds(valid), 2_000, MASK_DICT, |input, rng| {
        let split = input.iter().position(|&b| b == 0).unwrap_or(input.len());
        let text = String::from_utf8_lossy(&input[..split]);
        let name = input.get(split + 1..).unwrap_or(b"name.tar.gz");
        // Names are at most 255 bytes on disk.
        let name = OsStr::from_bytes(&name[..name.len().min(255)]);
        let options = MaskOpts {
            case_insensitive: rng.chance(50),
        };
        if let Ok(rename) = RenameMask::parse(&text) {
            let out = rename.apply(name);
            assert!(out.len() <= (text.len() + 1) * (name.len() + 1));
            let _ = rename.target();
        }
        match Mask::parse(&text, options) {
            Ok(mask) => {
                assert_eq!(mask.source(), text);
                let hit = mask.is_match(name);
                let _ = mask.is_match(OsStr::new(""));
                let _ = mask.is_match(OsStr::from_bytes(&[b'a'; 255]));
                format!("ok {hit}")
            }
            Err(e) => e
                .to_string()
                .rsplit(':')
                .next()
                .unwrap_or_default()
                .to_owned(),
        }
    });
}

// ---------------------------------------------------------------- panelize

const PANEL_DICT: &[&[u8]] = &[
    b"\n",
    b"\r\n",
    b"\r",
    b"\0",
    b"/",
    b"./",
    b"../",
    b"//",
    b".",
    b"..",
    b" ",
    b"\xff",
    b"\x1b[31m",
];

#[test]
fn fuzz_panelize_output() {
    let long = vec![b'a'; 20_000];
    let exact = [&vec![b'a'; 4096][..], b"\n", &vec![b'b'; 4097], b"\nz"].concat();
    let valid: &[&[u8]] = &[
        b"a.txt\n./sub/b\n/abs/c\n\n\r\nd e\r\n",
        b"a\nb\0\xff\xfe\0../x\0",
        b".\n./\n/\n..\n",
        &long,
        &exact,
    ];
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("output");
    suite("panelize", seeds(valid), 600, PANEL_DICT, |input, rng| {
        let delimiter = if rng.chance(50) {
            Delimiter::Newline
        } else {
            Delimiter::Nul
        };
        let cwd = Path::new("/work");
        let parsed = parse_paths(cwd, input, delimiter);
        assert!(parsed.iter().all(|p| p.is_absolute()));
        // The streaming parser (through a real command) agrees, apart from over-long items.
        if rng.chance(2) {
            let mut data = input.to_vec();
            if rng.chance(30) {
                data = data.repeat(1 + 200_000 / (data.len() + 1));
            }
            fuzz::put(&output, &data);
            let spec = PanelizeSpec {
                cwd: dir.path().to_owned(),
                command: "cat output".to_owned(),
                shell: Some(PathBuf::from("/bin/sh")),
                delimiter,
            };
            let mut streamed = Vec::new();
            let mut done = 0;
            run_panelize(&spec, &CancelToken::new(), &mut |event| match event {
                PanelizeEvent::Paths(p) => streamed.extend(p),
                PanelizeEvent::Done(_) => done += 1,
                PanelizeEvent::Warning(_) => {}
            })
            .unwrap();
            assert_eq!(done, 1);
            let sep = if delimiter == Delimiter::Nul {
                0
            } else {
                b'\n'
            };
            let short: Vec<u8> = data
                .split(|&b| b == sep)
                .filter(|item| item.len() <= 4096)
                .flat_map(|item| item.iter().copied().chain([sep]))
                .collect();
            assert_eq!(streamed, parse_paths(dir.path(), &short, delimiter));
        }
        format!("{delimiter:?} {}", parsed.len().min(8))
    });
}

// ---------------------------------------------------------------- command line and OSC 7

const LINE_DICT: &[&[u8]] = &[
    b"cd ",
    b"cd",
    b"--",
    b"-",
    b"~",
    b"~/",
    b"..",
    b"/",
    b"'",
    b"\"",
    b"\\",
    b" ",
    b"\t",
    b"$",
    b"`",
    b";",
    b"|",
    b"&",
    b"*",
    b"%",
    b"%%",
    b"%2",
    b"%2F",
    b"%00",
    b"%FF",
    b"%zz",
    b"file://",
    b"localhost",
    b"\0",
    b"\n",
    b"\x1b",
    b"\x07",
    b"\xff",
    "é".as_bytes(),
    "€".as_bytes(),
    "😀".as_bytes(),
    b"%s",
    b"%f",
    b"%{input:",
    b"}",
    b"Ctrl+",
    b"Alt+",
    b"Shift+",
    b"Super+",
    b"F12",
    b"Gray",
];

fn os(bytes: &[u8]) -> OsString {
    OsString::from_vec(bytes.to_vec())
}

#[test]
fn fuzz_command_line_and_osc7() {
    let valid: &[&[u8]] = &[
        b"cd ~/src",
        b"cd 'my dir' ",
        b"cd -- \"a \\\" b\"",
        b"cd /a/../b\\ c",
        b"file://host/tmp/a%20b/%FF",
        b"file://h%C3%A9",
        b"echo %s %f %{input:Name?} %%",
        b"Ctrl+Alt+Shift+Super+F24",
        b"mask: a\nab\nabc\n\xff\xfe",
    ];
    suite("cmdline", seeds(valid), 3_000, LINE_DICT, |input, rng| {
        let line = String::from_utf8_lossy(input);
        let target = parse_cd(&line);
        let _ = parse_cd_target(&line, Path::new("/data/work"), Path::new("/home/u"));
        let _ = parse_cd_target(&line, Path::new(""), Path::new(""));

        // OSC 7 arrives from whatever runs in the terminal.
        let parsed = osc7_parse(input);
        let _ = osc7_to_path(&line);
        let path = PathBuf::from(os(input));
        let host = String::from_utf8_lossy(&input[..input.len().min(8)]);
        let uri = osc7_encode(&host, &path);
        let (host_back, back) = osc7_parse(uri.as_bytes()).expect("own URI parses");
        assert_eq!(host_back, host);
        if input.starts_with(b"/") {
            assert_eq!(back, path);
        }

        let name = os(input);
        let _ = shell_quote(&name);
        for style in [QuoteStyle::Posix, QuoteStyle::Fish] {
            let _ = shell_quote_for(style, &name);
            let _ = shell_quote_bytes_for(style, &name);
            let _ = cd_command_for(style, &path);
        }
        let _ = cd_command(&path);

        let names: Vec<OsString> = input.split(|&b| b == b'\n').take(50).map(os).collect();
        let prefix = &input[..rng.below(input.len().min(20) + 1)];
        let completion = complete_in(&names, OsStr::from_bytes(prefix));
        for m in &completion.matches {
            assert!(m.as_bytes().starts_with(prefix));
        }
        let _ = common_prefix(&names);

        let mut ring = HistoryRing::new(rng.below(4));
        for l in line.lines().take(20) {
            ring.push(l);
        }
        assert!(ring.len() <= ring.capacity());

        for token in line.split_whitespace().take(20) {
            if let Ok(chord) = token.parse::<KeyChord>() {
                assert_eq!(chord.to_string().parse::<KeyChord>().ok(), Some(chord));
            }
        }

        let ctx = ExpandCtx {
            cursor: rng.chance(70).then_some(name.as_os_str()),
            selection: &names[..rng.below(names.len().min(3) + 1)],
            dir: &path,
            other_dir: Path::new("/o"),
            other_cursor: rng.chance(50).then_some(name.as_os_str()),
        };
        let valid = validate_template(&line);
        if let Ok(e) = expand(&line, &ctx, QuoteStyle::Posix) {
            assert!(valid.is_ok());
            let answers = vec![line.to_string(); e.prompts().len().min(8)];
            let _ = e.fill_inputs(&answers);
        }
        format!(
            "{:?} osc{}",
            std::mem::discriminant(&target),
            parsed.is_some()
        )
    });
}

// ---------------------------------------------------------------- batch rename text, undo log

#[test]
fn fuzz_batch_rename_input() {
    const DICT: &[&[u8]] = &[
        b"\n",
        b"\r\n",
        b"\r",
        b"/",
        b".",
        b"..",
        b"\0",
        b"[[steps]]\n",
        b"=",
        b"\"",
        b"[",
        b"]",
        b"\xff",
        b"version = 99\n",
        b"dir = \"/\"\n",
    ];
    let valid: &[&[u8]] = &[
        b"a\nb\nc\n",
        b"x\r\ny\r\nz",
        b"dir = \"/tmp\"\n[[steps]]\nfrom = \"a\"\nto = \"b\"\n",
    ];
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("undo.toml");
    let old: Vec<OsString> = ["a", "b", "c"].map(OsString::from).into();
    suite("batch-rename", seeds(valid), 500, DICT, |input, _| {
        let text = String::from_utf8_lossy(input);
        let _ = to_editor_text(&[os(input), OsString::from("a")]);
        fuzz::put(&log, input);
        let loaded = load_undo_log(&log).is_ok();
        match parse_edited(&old, &text) {
            Ok(ops) => format!("ok {} {loaded}", ops.len()),
            Err(e) => format!("{:?} {loaded}", std::mem::discriminant(&e)),
        }
    });
}
