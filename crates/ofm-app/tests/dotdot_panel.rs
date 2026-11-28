//! A panel asked for a folder through `link/..` (`ofm link/..`, a typed path): it shows, and
//! every command works on, the folder the file system finds there. Driven through
//! `AppContext::execute` with the real engine, on temp dirs only. Needs a display (Xvfb) and
//! skips itself without one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod fileops_support;

use std::fs;

use fileops_support::*;
use gtk::prelude::*;
use ofm_app::panel::LoadOpts;
use ofm_core::paths::has_dotdot;
use ofm_core::{Location, cmd};
use ofm_testkit::tree::TreeSpec;

#[test]
fn a_panel_opened_through_dotdot_works_on_the_folder_it_shows() {
    if !init() {
        return;
    }
    let fx = Fixture::new(
        "io.github.mscoder.Ofm.TestDotdot",
        TreeSpec::new(),
        TreeSpec::new(),
        theme_from_env().as_deref(),
    );
    let root = fs::canonicalize(fx.left.path()).unwrap();
    let (proj, work) = (root.join("data/proj"), root.join("work"));
    fs::create_dir_all(proj.join("sub")).unwrap();
    fs::create_dir(&work).unwrap();
    fs::write(proj.join("a"), "mine").unwrap();
    fs::write(work.join("b"), "bystander").unwrap();
    std::os::unix::fs::symlink(proj.join("sub"), work.join("link")).unwrap();
    let asked = Location::Local(work.join("link/.."));

    let panel = fx.ctx.host(0).active();
    fx.ctx.set_active_side(0);
    panel.load(asked.clone(), LoadOpts::default());
    settle(&fx.ctx);
    assert_eq!(panel.location(), Location::Local(proj.clone()));

    // A tab created for such a path (locked tabs, session restore) never records the `..`.
    let tab = fx.ctx.host(0).add_tab(asked, true);
    settle(&fx.ctx);
    assert_eq!(tab.location(), Location::Local(proj.clone()));
    let history = tab.history.borrow().entries().to_vec();
    assert_eq!(history, [Location::Local(proj.clone())]);
    assert!(
        history
            .iter()
            .all(|l| !l.local_path().is_some_and(has_dotdot))
    );

    // A reload while the `..` path is still being resolved does not drop the navigation.
    panel.load(Location::Local(work.clone()), LoadOpts::default());
    settle(&fx.ctx);
    panel.load(Location::Local(work.join("link/..")), LoadOpts::default());
    panel.reload();
    panel.reload_and_focus("a".into());
    settle(&fx.ctx);
    assert_eq!(panel.location(), Location::Local(proj.clone()));

    // Shift+F6 a -> b.
    pump_until("a listed", || {
        tab.mutate(|m| m.set_cursor_name("a".as_ref()))
    });
    fx.run(cmd::FILE_RENAME);
    fx.entry("ofm-transfer-mask").set_text("b");
    fx.run(cmd::DIALOG_OK);
    pump_until("renamed", || proj.join("b").exists());
    assert_eq!(fs::read_to_string(proj.join("b")).unwrap(), "mine");
    assert!(!proj.join("a").exists());
    assert_eq!(fs::read_to_string(work.join("b")).unwrap(), "bystander");
    fx.win.window.close();
}
