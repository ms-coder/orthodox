//! T9.3 robustness: mutation fuzzing of every file OFM reads from the config and state
//! directories (F28, F29, F30, F33): keymap, theme, config, user menu, session/history/trust.
//! Quick by default; `OFM_FUZZ_SECS=600` for the long run (see `docs/ROBUSTNESS.md`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::{OsStr, OsString};
use std::path::Path;

use ofm_config::highlight::style_for;
use ofm_config::history::{History, push_recent};
use ofm_config::menu::{
    LocalMenuStatus, TrustStore, UserMenu, install_default_global, parse_local,
};
use ofm_config::session::Session;
use ofm_config::theme::{Color, Theme};
use ofm_config::{Config, ConfigPaths, Keymap, Preset, TypingMode, defaults};
use ofm_core::cmdline::QuoteStyle;
use ofm_core::mask::{Mask, MaskOpts};
use ofm_core::menu_expand::{ExpandCtx, expand, validate_template};
use ofm_core::{Entry, EntryKind, KeyChord, KeyContext, cmd};
use ofm_testkit::fuzz::{self, Rng, Suite, TrackingAlloc};

#[global_allocator]
static ALLOC: TrackingAlloc = TrackingAlloc;

const DICT: &[&[u8]] = &[
    b"\n",
    b"=",
    b"\"",
    b"'",
    b"\"\"\"",
    b"'''",
    b"[",
    b"]",
    b"[[",
    b"]]",
    b"{",
    b"}",
    b",",
    b".",
    b"#",
    b"\\",
    b"\\u0000",
    b"\\U0010FFFF",
    b"\\ud800",
    b"true",
    b"-1",
    b"0",
    b"4294967296",
    b"9223372036854775807",
    b"1e400",
    b"nan",
    b"-inf",
    b"1979-05-27T07:32:00Z",
    b"\r\n",
    b"\r",
    b"\t",
    b"\xef\xbb\xbf",
    b"\xff",
    "é".as_bytes(),
    "𝄞".as_bytes(),
    b"[theme]\n",
    b"theme = ",
    b"theme.name = \"x\"\n",
    b"name = \"x\"\n",
    b"[[highlight]]\n",
    b"[[item]]\n",
    b"[[editor.rule]]\n",
    b"[panels]\n",
    b"[global]\n",
    b"[viewer]\n",
    b"mask = \"{a,b}*\"\n",
    b"attr = \"archive\"\n",
    b"fg = \"@accent\"\n",
    "#é1234".as_bytes(),
    "#12345é".as_bytes(),
    b"#FFFFFFFF",
    b"@",
    b"Ctrl+",
    b"Alt+",
    b"Shift+",
    b"F99",
    b"KP",
    b"Gray+",
    b"++",
    b"\"Ctrl+X\" = \"file.copy\"\n",
    b"\"F5\" = \"\"\n",
    b"%",
    b"%%",
    b"%{input:",
    b"%{",
    b"}%s %f %d %D %F %n",
    b"command = \"%s %{input:x}\"\n",
    b"preset = \"mc\"\n",
    b"typing = \"quick_search\"\n",
    b"split_ratio = nan\n",
    b"path_bytes = [47, 0, 255]\n",
    b"sha256 = \"00\"\n",
    b"path = \"%GG%2\"\n",
];

/// True for the long, time-based run (`OFM_FUZZ_SECS` set); false for the quick default run.
fn long_run() -> bool {
    std::env::var_os("OFM_FUZZ_SECS").is_some()
}

/// How much the quick run shrinks the [`hostile`] structures by. They exist to hit the limits of
/// the parsers (TOML nesting depth 128, brace expansion budget 64, ...), which a hundredth of the
/// size hits just the same — a debug build needs about 0.5 ms per KB and file, so the full sizes
/// alone would take the quick run from seconds to the better part of a minute.
const QUICK_HOSTILE_SHRINK: usize = 100;

/// Hostile structure no mutator would reach: very deep nesting and long runs. Sizes are divided
/// by `shrink` (1 in the long run); the 200-deep array stays as it is (it is tiny).
fn hostile(shrink: usize) -> Vec<Vec<u8>> {
    let n = |count: usize| count / shrink;
    [
        format!("a = {}", "[".repeat(n(100_000))),
        format!("a = {}", "{ b = ".repeat(n(50_000))),
        format!("a = {}1{}", "[".repeat(200), "]".repeat(200)),
        format!("{}a = 1", "a.".repeat(n(20_000))),
        format!("[{}a]\n", "a.".repeat(n(20_000))),
        "[[item]]\n".repeat(n(5_000)),
        "[[highlight]]\n".repeat(n(5_000)),
    ]
    .into_iter()
    .map(String::into_bytes)
    .collect()
}

fn seeds(valid: &[&str]) -> Vec<Vec<u8>> {
    let shrink = if long_run() { 1 } else { QUICK_HOSTILE_SHRINK };
    let mut out: Vec<Vec<u8>> = valid.iter().map(|s| s.as_bytes().to_vec()).collect();
    out.push(Vec::new());
    out.extend(hostile(shrink));
    out
}

struct Dirs {
    root: tempfile::TempDir,
    paths: ConfigPaths,
}

fn dirs() -> Dirs {
    let root = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::with_dirs(root.path().join("config"), root.path().join("state"));
    std::fs::create_dir_all(paths.themes_dir()).unwrap();
    std::fs::create_dir_all(&paths.state_dir).unwrap();
    Dirs { root, paths }
}

fn suite(
    name: &'static str,
    seeds: Vec<Vec<u8>>,
    quick: u64,
    exec: impl FnMut(&[u8], &mut Rng) -> String,
) {
    let mut suite = Suite::new(name, seeds, quick);
    suite.mem_limit = 200 << 20;
    fuzz::run(
        suite,
        |rng, data, donor| fuzz::mutate(rng, data, donor, DICT),
        |_, c| c.to_vec(),
        exec,
    )
    .assert_clean();
}

fn head(message: &str) -> String {
    message.lines().last().unwrap_or_default().to_owned()
}

#[test]
fn fuzz_keymap() {
    let d = dirs();
    let valid = [
        defaults::KEYMAP_FAR,
        defaults::KEYMAP_TC,
        defaults::KEYMAP_MC,
        "version = 1\n[panels]\n\"Ctrl+Alt+Shift+F24\" = \"file.copy\"\n\"KP.\" = \"\"\n",
    ];
    suite("keymap", seeds(&valid), 150, |input, rng| {
        let text = String::from_utf8_lossy(input);
        let parsed = Keymap::from_toml_with_warnings(&text, "fuzz.toml");
        let _ = Keymap::from_toml(&text, "fuzz.toml");
        fuzz::put(&d.paths.keymap_file(), input);
        let preset = *rng.pick(&[Preset::Far, Preset::Tc, Preset::Mc]);
        let typing = *rng.pick(&[None, Some(TypingMode::CommandLine)]);
        let (map, warnings, config_warnings) = Keymap::load_with_warnings(&d.paths, preset, typing);
        for w in &warnings {
            assert!(!w.message().is_empty());
        }
        for w in &config_warnings {
            let _ = (w.message(), w.file(), w.to_warning());
        }
        let _ = (
            map.conflicts(),
            map.unbound_commands(),
            map.chords_for(cmd::SELECT_ALL),
        );
        for (ctx, chord) in map.chords_for(cmd::SELECT_ALL) {
            let _ = (map.lookup(ctx, chord), map.resolve_in(ctx, chord));
        }
        for token in text.split(['"', '\'', ' ', '\n']).take(200) {
            if let Ok(chord) = token.parse::<KeyChord>() {
                assert_eq!(
                    chord.to_string().parse::<KeyChord>().ok(),
                    Some(chord),
                    "{token:?}"
                );
                let _ = map.resolve_main(chord, rng.chance(50));
                let _ = map.resolve_in(KeyContext::Viewer, chord);
            }
        }
        match parsed {
            Ok((_, w, _)) => format!("ok {}", w.first().map(|w| w.message()).unwrap_or_default()),
            Err(e) => head(&e.to_string()),
        }
    });
}

#[test]
fn fuzz_theme() {
    let d = dirs();
    let valid = [
        defaults::THEME_FAR_BLUE,
        defaults::THEME_COMMANDER_LIGHT,
        defaults::THEME_ADWAITA,
    ];
    let names: [&[u8]; 6] = [
        b"a.tar.gz",
        b".hidden",
        b"x.RS",
        b"\xff\xfe.zip",
        b"..",
        b"",
    ];
    suite("theme", seeds(&valid), 80, |input, rng| {
        let text = String::from_utf8_lossy(input);
        let theme = Theme::from_toml(&text, "fuzz.toml");
        let file = d.paths.themes_dir().join("fuzz.toml");
        fuzz::put(&file, input);
        let (themes, warnings) = Theme::discover(&d.paths);
        assert!(themes.len() >= 3, "built-ins always present");
        for w in &warnings {
            assert!(!w.message.is_empty());
        }
        for token in text.split(['"', '\n']).take(300) {
            let c = Color(token.to_owned());
            let _ = (c.parse_rgba(), c.role(), c.is_valid());
        }
        match theme {
            Ok(theme) => {
                let bad = theme.invalid_colors();
                for _ in 0..20 {
                    let name: &[u8] = rng.pick(&names);
                    let mut e = Entry::new(
                        <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name),
                        EntryKind::File,
                    );
                    e.mode = rng.next_u64() as u32;
                    let _ = style_for(&theme.highlight, &e);
                }
                format!("ok {}", bad.len().min(3))
            }
            Err(e) => head(&e.to_string()),
        }
    });
}

#[test]
fn fuzz_config() {
    let d = dirs();
    let valid = [
        defaults::CONFIG,
        "theme = \"far-blue\"\n",
        "theme = { name = \"adwaita\", live_reload = false } # c\n",
        "# comment\r\ntheme.name = \"x\"\r\n[panels]\r\nsort = \"size\"\r\n",
    ];
    suite("config", seeds(&valid), 150, |input, rng| {
        let file = d.paths.config_file();
        fuzz::put(&file, input);
        let (config, warnings) = Config::load_with_warnings(&d.paths);
        let _ = Config::load(&d.paths);
        for w in &warnings {
            let _ = (w.message(), w.to_warning());
        }
        let _ = (config.preset(), config.typing());
        let broken = warnings
            .iter()
            .any(|w| matches!(w, ofm_config::ConfigWarning::Invalid { .. }));
        // In-place theme save must keep the file loadable and store exactly the name.
        let name = rng.tokens(
            &["a", "-", "é", "\"", "'", "\\", "\n", "#", "]", "😀", " "],
            6,
        );
        let saved = Config::save_theme_choice(&d.paths, &name);
        if saved.is_err() {
            let now = std::fs::read(&file).unwrap();
            assert_eq!(now, input, "a refused save changed the file: {saved:?}");
        }
        if saved.is_ok() && !broken && std::str::from_utf8(input).is_ok() {
            let (after, w) = Config::load_with_warnings(&d.paths);
            assert_eq!(
                after.theme.name, name,
                "theme choice not persisted; warnings {w:?}"
            );
            assert_eq!(after.panels.sort, config.panels.sort, "other keys changed");
        }
        // Full save round-trips.
        config.save(&d.paths).unwrap();
        let (again, _) = Config::load(&d.paths);
        assert_eq!(again.theme.name, config.theme.name);
        warnings
            .first()
            .map_or_else(|| "clean".to_owned(), |w| head(&w.message()))
    });
}

#[test]
fn fuzz_user_menu() {
    let d = dirs();
    let here = d.root.path().join("project");
    std::fs::create_dir_all(&here).unwrap();
    let valid = [
        defaults::MENU,
        "version = 1\n[[item]]\nkey = \"é\"\ntitle = \"t\"\ncommand = \"a %f %F %n %% %{input:q}\"\nmask = \"*.{a,b};!x\"\n",
    ];
    suite("menu", seeds(&valid), 100, |input, rng| {
        let text = String::from_utf8_lossy(input);
        let (menu, warnings) = parse_local(&text, Path::new("/p/.ofm-menu.toml"));
        fuzz::put(&d.paths.menu_file(), input);
        let _ = install_default_global(&d.paths).unwrap();
        let (global, _) = UserMenu::load_global(&d.paths);
        let merged = UserMenu::merged(Some(menu), global);

        fuzz::put(&here.join(".ofm-menu.toml"), input);
        let (mut trust, _) = TrustStore::load(&d.paths);
        if let Ok(LocalMenuStatus::Untrusted { hash, .. }) = trust.local_menu_status(&here)
            && rng.chance(30)
        {
            trust.trust(&here, &hash).unwrap();
            assert!(matches!(
                trust.local_menu_status(&here),
                Ok(LocalMenuStatus::Trusted { .. })
            ));
        }

        let names = [OsString::from("a b"), OsString::from("-x'\"$(y)")];
        let ctx = ExpandCtx {
            cursor: rng.chance(80).then(|| names[1].as_os_str()),
            selection: &names[..rng.below(3)],
            dir: Path::new("/d ir"),
            other_dir: Path::new("/o"),
            other_cursor: rng.chance(50).then(|| names[0].as_os_str()),
        };
        for item in merged.item.iter().take(40) {
            let _ = Mask::parse(&item.mask, MaskOpts::default())
                .map(|m| m.is_match(OsStr::new("file.tar.gz")));
            let valid = validate_template(&item.command);
            let style = *rng.pick(&[QuoteStyle::Posix, QuoteStyle::Fish]);
            if let Ok(expanded) = expand(&item.command, &ctx, style) {
                assert!(valid.is_ok(), "expand accepted what validate rejects");
                let answers = vec!["x".to_owned(); expanded.prompts().len()];
                let _ = expanded.fill_inputs(&answers);
            }
        }
        warnings
            .first()
            .map_or_else(|| "clean".to_owned(), |w| head(&w.message))
    });
}

#[test]
fn fuzz_state_files() {
    let d = dirs();
    let session = "version = 1\nsplit_ratio = 0.4\nactive_panel = 1\n[window]\nwidth = 800\n\
                   height = 600\n[[panels]]\nactive_tab = 0\n[[panels.tabs]]\npath = \"/tmp\"\n\
                   cursor_name_bytes = [255, 97]\n[[panels]]\n";
    let history = "version = 1\ncommands = [\"ls\", \"\"]\nmasks = [\"*\"]\n[[hotlist]]\n\
                   title = \"t\"\npath_bytes = [47, 255]\n";
    let trust = "version = 1\n[[trusted]]\npath = \"/p/%FF.toml\"\nsha256 = \"\
                 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"\n";
    suite(
        "state",
        seeds(&[session, history, trust]),
        80,
        |input, rng| {
            fuzz::put(&d.paths.session_file(), input);
            fuzz::put(&d.paths.history_file(), input);
            fuzz::put(&d.paths.state_dir.join("menu-trust.toml"), input);
            let (s, ws) = Session::load(&d.paths);
            for tab in s.panels.iter().flat_map(|p| &p.tabs).take(50) {
                let _ = (tab.path_buf(), tab.cursor_name_os());
            }
            let (mut h, _) = History::load(&d.paths);
            for b in h.hotlist.iter().take(50) {
                let _ = b.path_buf();
            }
            push_recent(
                &mut h.commands,
                &String::from_utf8_lossy(&input[..input.len().min(40)]),
            );
            let (_, wt) = TrustStore::load(&d.paths);
            // What was loaded must save and load back (or be reported, never panic).
            if s.save(&d.paths).is_ok() && rng.chance(50) {
                let (again, w) = Session::load(&d.paths);
                assert!(
                    w.is_empty() && again.panels == s.panels,
                    "session round-trip: {w:?}"
                );
            }
            if h.save(&d.paths).is_ok() {
                let (_, w) = History::load(&d.paths);
                assert!(w.is_empty(), "history round-trip: {w:?}");
            }
            format!(
                "{} {}",
                ws.len(),
                wt.first().map_or_else(String::new, |w| head(&w.message))
            )
        },
    );
}
