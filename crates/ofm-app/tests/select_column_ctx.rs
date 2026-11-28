//! F10: Shift+Left / Shift+Right extend the selection by columns (brief view); in a one-column
//! layout they do nothing, like Left / Right.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods // test fixture setup runs on the test thread
)]

use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use ofm_app::app::build_context;
use ofm_app::context::AppInit;
use ofm_app::panel::LoadState;
use ofm_app::window::MainWindow;
use ofm_config::ConfigPaths;
use ofm_core::{Location, cmd};
use ofm_testkit::tree::{FileSpec, TreeSpec};

fn pump_until(what: &str, mut done: impl FnMut() -> bool) {
    let main = glib::MainContext::default();
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn shift_left_right_extend_by_columns() {
    if gtk::init().is_err() {
        eprintln!("no display: skipping");
        return;
    }
    let _ = adw::init();

    let mut tree = TreeSpec::new();
    for i in 0..200 {
        tree = tree.file(format!("f{i:03}"), FileSpec::content(b"x"));
    }
    let t = tree.build_temp().unwrap();
    let cfg = TreeSpec::new().build_temp().unwrap();
    let paths = ConfigPaths::with_dirs(cfg.path().join("config"), cfg.path().join("state"));
    let ctx = build_context(AppInit {
        paths,
        left: Location::Local(t.path().to_owned()),
        right: Location::Local(t.path().to_owned()),
    });
    let app = adw::Application::builder()
        .application_id("io.github.mscoder.OfmTestSelectColumn")
        .build();
    app.register(gtk::gio::Cancellable::NONE).unwrap();
    let win = MainWindow::new(&app, &ctx);
    ctx.start_loading();
    win.window.present();
    pump_until("listings", || {
        ctx.panels
            .iter()
            .all(|h| h.active().state() == LoadState::Idle)
    });

    let c = ctx.active_controller();
    let selected = || c.model().selected_names().len();
    let cursor = || c.model().cursor().unwrap();

    ctx.execute(cmd::PANEL_VIEW_BRIEF);
    pump_until("columns", || c.geometry().columns > 1);
    let rows = c.geometry().rows_per_page;
    c.mutate(|m| m.set_cursor(1));

    // Right: everything passed over is marked, the destination is not (as Shift+Down).
    ctx.execute(cmd::SELECT_EXTEND_RIGHT);
    assert_eq!(cursor(), 1 + rows);
    assert_eq!(selected(), rows as usize);
    // Back with Left from there: the destination row stays unmarked by this step, the starting
    // row joins.
    ctx.execute(cmd::SELECT_EXTEND_LEFT);
    assert_eq!(cursor(), 1);
    assert_eq!(selected(), rows as usize + 1);

    // One column: nothing moves, nothing is marked.
    ctx.execute(cmd::SELECT_NONE);
    ctx.execute(cmd::PANEL_VIEW_FULL);
    pump_until("one column", || c.geometry().columns <= 1);
    ctx.execute(cmd::SELECT_EXTEND_RIGHT);
    ctx.execute(cmd::SELECT_EXTEND_LEFT);
    assert_eq!(cursor(), 1);
    assert_eq!(selected(), 0);
}
