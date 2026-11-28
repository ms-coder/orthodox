//! Own-destination safety with `..` and symlinked spellings (F13): since the UI no longer removes
//! `..` textually, the engine gets such paths and must still refuse to copy a folder into itself
//! and never overwrite or delete a source met under another spelling. Temp dirs only.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod t31_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ofm_jobs::{ConflictAnswer, CopyOpts, ErrorAction, JobSpec, LinkKind, Outcome, RealFs};
use ofm_testkit::temp::TempDir;
use t31_support::{copy_spec, move_spec, run_policy, run_quiet};

struct Tree {
    _tmp: TempDir,
    root: PathBuf,
}

/// `src/keep` (a file), `src/inner/`, `out/`, `alias -> src`, `work/link -> src/inner` (so
/// `work/link/..` is `src`).
fn tree() -> Tree {
    let tmp = TempDir::new().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    for d in ["src/inner", "out", "work"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(root.join("src/keep"), "content").unwrap();
    std::os::unix::fs::symlink(root.join("src"), root.join("alias")).unwrap();
    std::os::unix::fs::symlink(root.join("src/inner"), root.join("work/link")).unwrap();
    Tree { _tmp: tmp, root }
}

fn opts() -> CopyOpts {
    CopyOpts {
        on_conflict: Some(ConflictAnswer::Overwrite),
        ..CopyOpts::default()
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

fn assert_intact(t: &Tree) {
    assert_eq!(
        fs::read_to_string(t.root.join("src/keep")).unwrap(),
        "content"
    );
    assert_eq!(names(&t.root.join("src")), ["inner", "keep"]);
    assert_eq!(names(&t.root.join("src/inner")), Vec::<String>::new());
}

#[test]
fn a_folder_is_never_copied_or_moved_into_itself() {
    // Destinations inside `src`, none of them spelled so.
    let into_itself = [
        "alias",
        "alias/inner",
        "work/link",
        "work/link/..",
        "work/link/../new",
        // Through folders that do not exist yet: no lookup of the whole path can succeed.
        "out/new/../../src/inner",
        "out/new/../../src/other",
        "out/a/b/../../../work/link/../deeper",
    ];
    for dest in into_itself {
        for spec_of in [copy_spec, move_spec] {
            let t = tree();
            let spec = spec_of(&[t.root.join("src")], &t.root.join(dest), opts());
            let (out, _) = run_quiet(&spec);
            assert!(
                matches!(&out, Outcome::Failed { error, .. } if error.contains("inside")),
                "{dest}: {out:?}"
            );
            assert_intact(&t);
            assert_eq!(names(&t.root.join("out")), Vec::<String>::new(), "{dest}");
        }
    }
}

#[test]
fn the_same_file_under_another_spelling_is_never_replaced_or_deleted() {
    for dest in ["alias", "work/link/..", "src/inner/..", "out/new/../../src"] {
        for spec_of in [copy_spec, move_spec] {
            for item in ["keep", "inner"] {
                let t = tree();
                let spec = spec_of(&[t.root.join("src").join(item)], &t.root.join(dest), opts());
                // "Overwrite" even when asked: the engine must not act on it for the same item.
                let (out, _) = run_policy(
                    &spec,
                    Arc::new(RealFs),
                    ConflictAnswer::Skip,
                    ErrorAction::Skip,
                );
                assert!(out.report().is_some(), "{dest}/{item}: {out:?}");
                assert_intact(&t);
            }
        }
    }
}

#[test]
fn a_missing_folder_followed_by_dotdot_is_the_folder_it_started_in() {
    let t = tree();
    let spec = copy_spec(
        &[t.root.join("src/keep")],
        &t.root.join("out/new/../kept"),
        opts(),
    );
    let (out, _) = run_quiet(&spec);
    assert!(matches!(out, Outcome::Ok(_)), "{out:?}");
    assert_eq!(names(&t.root.join("out")), ["kept"]);
    assert_eq!(names(&t.root.join("out/kept")), ["keep"]);

    // Behind a symlink `..` is the kernel's: `work/link/..` is `src`, not `work`.
    let t = tree();
    let spec = move_spec(
        &[t.root.join("src/keep")],
        &t.root.join("work/link/../../out"),
        opts(),
    );
    let (out, _) = run_quiet(&spec);
    assert!(matches!(out, Outcome::Ok(_)), "{out:?}");
    assert_eq!(names(&t.root.join("out")), ["keep"]);
    assert_eq!(names(&t.root.join("work")), ["link"]);
}

#[test]
fn a_relative_link_is_written_from_the_real_folders() {
    let t = tree();
    let link = |target: &str, at: &str| JobSpec::Link {
        target: t.root.join(target),
        link: t.root.join(at),
        kind: LinkKind::SymbolicRelative,
    };
    // (target, link path) -> stored text
    for (target, at, stored) in [
        ("src/keep", "out/l", "../src/keep"),
        // The link's folder is reached through a symlink: written from `src/inner`.
        ("src/keep", "work/link/l", "../keep"),
        ("work/link/../keep", "out/m", "../src/keep"),
        // A target that is itself a symlink stays one.
        ("work/link", "out/n", "../work/link"),
    ] {
        let (out, _) = run_quiet(&link(target, at));
        assert!(matches!(out, Outcome::Ok(_)), "{at}: {out:?}");
        assert_eq!(
            fs::read_link(t.root.join(at)).unwrap().as_os_str(),
            stored,
            "{at}"
        );
    }
}
