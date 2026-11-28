//! `..` behind a symlink (F13, F18, F26; data safety): what the dialogs build, run by the real
//! engine on real files. `work/link -> data/proj/sub`, so a panel at `work/link/..` shows
//! `data/proj`; removing the `..` textually would give `work`. No display needed; everything
//! stays inside a temp dir.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ofm_app::desktop::newfile;
use ofm_app::dialogs::copy::{TransferInput, TransferKind, build_transfer};
use ofm_app::dialogs::link::{LinkChoice, build_link};
use ofm_app::dialogs::mkdir::build_mkdir;
use ofm_app::panel::archive_extract::{ExtractInput, build_extract};
use ofm_core::Location;
use ofm_jobs::{JobSpec, Outcome, RealFs, ScriptedSink, run_sync};
use ofm_testkit::temp::TempDir;
use ofm_vfs::archive::PasswordSource;

struct Tree {
    _tmp: TempDir,
    root: PathBuf,
    /// The panel path with `..`: `work/link/..`.
    panel: PathBuf,
    /// The folder it shows: `data/proj`.
    proj: PathBuf,
    /// The folder the textual reading would give.
    work: PathBuf,
    other: PathBuf,
}

fn tree() -> Tree {
    let tmp = TempDir::new().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let (proj, work, other) = (
        root.join("data/proj"),
        root.join("work"),
        root.join("other"),
    );
    for d in [&proj.join("sub"), &work, &other] {
        fs::create_dir_all(d).unwrap();
    }
    std::os::unix::fs::symlink(proj.join("sub"), work.join("link")).unwrap();
    Tree {
        panel: work.join("link/.."),
        _tmp: tmp,
        root,
        proj,
        work,
        other,
    }
}

fn run(spec: &JobSpec) {
    let (sink, rec) = ScriptedSink::refusing();
    let out = run_sync(spec, Arc::new(RealFs), sink);
    assert!(matches!(out, Outcome::Ok(_)), "{spec:?}: {out:?}");
    assert!(rec.lock().unwrap().questions.is_empty(), "{spec:?}");
}

/// The entries of `dir`, sorted.
fn names(dir: &Path) -> Vec<OsString> {
    let mut out: Vec<OsString> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    out.sort();
    out
}

fn transfer(
    kind: TransferKind,
    source: &Path,
    src_dir: &Path,
    dest_text: &str,
    dest_origin: Option<&Path>,
    mask: &str,
) -> JobSpec {
    build_transfer(&TransferInput {
        kind,
        sources: vec![Location::Local(source.to_path_buf())],
        names: vec![source.file_name().unwrap().to_owned()],
        src_dir: Some(src_dir),
        home: Path::new("/nonexistent-home"),
        dest_text,
        dest_origin,
        mask_text: mask,
        follow_symlinks: false,
        sync: false,
        // `[general] confirm_overwrite = false`: the case that destroys files silently.
        overwrite_silently: true,
    })
    .expect("a valid transfer")
}

#[test]
fn rename_stays_in_the_folder_shown() {
    let t = tree();
    fs::write(t.proj.join("a"), "mine").unwrap();
    fs::write(t.work.join("b"), "bystander").unwrap();

    run(&transfer(
        TransferKind::Rename,
        &t.panel.join("a"),
        &t.panel,
        "",
        None,
        "b",
    ));

    assert_eq!(fs::read_to_string(t.proj.join("b")).unwrap(), "mine");
    assert!(!t.proj.join("a").exists());
    assert_eq!(fs::read_to_string(t.work.join("b")).unwrap(), "bystander");
}

#[test]
fn copy_and_move_into_the_prefilled_folder_reach_it() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let t = tree();
        let src = t.other.join("f");
        fs::write(&src, "new").unwrap();
        fs::write(t.work.join("f"), "bystander").unwrap();
        // The dialog fills the field with the other panel's folder, unchanged.
        let shown = t.panel.to_string_lossy().into_owned();

        run(&transfer(kind, &src, &t.other, &shown, Some(&t.panel), "f"));

        assert_eq!(fs::read_to_string(t.proj.join("f")).unwrap(), "new");
        assert_eq!(fs::read_to_string(t.work.join("f")).unwrap(), "bystander");
        assert_eq!(src.exists(), kind == TransferKind::Copy);
    }
}

#[test]
fn a_typed_relative_destination_is_resolved_by_the_file_system() {
    let t = tree();
    let panel = t.work.join("link"); // shows data/proj/sub
    fs::write(panel.join("f"), "x").unwrap();
    fs::create_dir(t.proj.join("out")).unwrap();

    run(&transfer(
        TransferKind::Move,
        &panel.join("f"),
        &panel,
        "../out",
        None,
        "f",
    ));

    assert_eq!(fs::read_to_string(t.proj.join("out/f")).unwrap(), "x");
    assert!(!t.work.join("out").exists());
}

#[test]
fn mkdir_creates_in_the_folder_shown() {
    let t = tree();
    let path = build_mkdir(&t.panel, "made", &t.root).unwrap();
    run(&JobSpec::Mkdir { path });
    let path = build_mkdir(&t.work.join("link"), "../beside", &t.root).unwrap();
    run(&JobSpec::Mkdir { path });

    assert!(t.proj.join("made").is_dir());
    assert!(t.proj.join("beside").is_dir());
    assert_eq!(names(&t.work), ["link"]);
    // `x/..` is not a new folder.
    assert!(build_mkdir(&t.panel, "x/..", &t.root).is_err());
}

#[test]
fn a_new_file_is_created_in_the_folder_shown() {
    let t = tree();
    let path = newfile::build_path(&t.panel, "n.txt", &t.root).unwrap();
    assert_eq!(
        newfile::create(&RealFs, &path).unwrap(),
        newfile::Created::New
    );
    assert!(t.proj.join("n.txt").is_file());
    assert_eq!(names(&t.work), ["link"]);
}

fn link_spec(target: &Path, text: &str, base: &Path, choice: LinkChoice) -> JobSpec {
    build_link(target, false, text, None, base, Path::new("/h"), choice).expect("a valid link")
}

#[test]
fn links_are_created_where_shown_and_reach_their_target() {
    let t = tree();
    fs::write(t.proj.join("a"), "target").unwrap();

    // Absolute symlink and hard link, both named relative to the `..` panel.
    for (name, choice) in [
        ("abs", LinkChoice::SymbolicAbsolute),
        ("hard", LinkChoice::Hard),
    ] {
        run(&link_spec(&t.panel.join("a"), name, &t.panel, choice));
        assert_eq!(fs::read_to_string(t.proj.join(name)).unwrap(), "target");
    }
    assert_eq!(names(&t.work), ["link"]);

    // Relative symlinks: into another folder, and into a folder reached through a symlink.
    fs::create_dir_all(t.other.join("deep/er")).unwrap();
    std::os::unix::fs::symlink(t.other.join("deep/er"), t.work.join("far")).unwrap();
    for dir in [t.other.clone(), t.work.join("far"), t.panel.clone()] {
        let at = dir.join("rel");
        run(&link_spec(
            &t.panel.join("a"),
            &at.to_string_lossy(),
            &t.panel,
            LinkChoice::SymbolicRelative,
        ));
        assert!(fs::read_link(&at).unwrap().is_relative(), "{at:?}");
        assert_eq!(fs::read_to_string(&at).unwrap(), "target", "{at:?}");
    }
    assert_eq!(fs::read_link(t.proj.join("rel")).unwrap().as_os_str(), "a");
}

#[test]
fn extract_goes_to_the_folder_shown() {
    let t = tree();
    fs::write(t.other.join("inside"), "packed").unwrap();
    fs::create_dir(t.other.join("dir")).unwrap();
    fs::write(t.other.join("dir/nested"), "deep").unwrap();
    let archive = t.other.join("x.tar");
    let ok = std::process::Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(&t.other)
        .args(["inside", "dir"])
        .status()
        .unwrap();
    assert!(ok.success());
    fs::write(t.work.join("inside"), "bystander").unwrap();
    let shown = t.panel.to_string_lossy().into_owned();

    let spec = build_extract(&ExtractInput {
        archive: &archive,
        inner_dir: Path::new(""),
        names: &[OsString::from("inside"), OsString::from("dir")],
        dest_text: &shown,
        dest_origin: Some(&t.panel),
        home: &t.root,
        overwrite_silently: true,
        sync: false,
        passwords: &PasswordSource::none(),
    })
    .unwrap();
    run(&spec);

    assert_eq!(fs::read_to_string(t.proj.join("inside")).unwrap(), "packed");
    assert_eq!(
        fs::read_to_string(t.proj.join("dir/nested")).unwrap(),
        "deep"
    );
    assert_eq!(
        fs::read_to_string(t.work.join("inside")).unwrap(),
        "bystander"
    );
    assert_eq!(names(&t.work), ["inside", "link"]);
}
