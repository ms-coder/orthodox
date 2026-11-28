//! Findings of docs/UI-WALKTHROUGH.md with REAL X input (`xdotool`) on the in-process window:
//! command line selection (2), splitter drag (3), many tabs in a narrow window (4), Alt+letters
//! in quick search (5), small windows (7, 8) and the live switch to Adwaita (9). Needs a display
//! and `xdotool`; skips itself without them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod fileops_support;

use std::process::Command;

use fileops_support::*;
use gtk::glib;
use gtk::prelude::*;
use ofm_app::navigation::{quicksearch, tabs};
use ofm_app::window::layout::LayoutState;
use ofm_core::cmd;
use ofm_testkit::tree::{FileSpec, TreeSpec};

/// Raw key codes (us layout).
const ALT_L: &str = "64";
const KEY_S: &str = "39";
const KEY_U: &str = "30";
const KEY_X: &str = "53";

fn xdotool(args: &[&str]) -> String {
    let out = Command::new("xdotool")
        .args(args)
        .output()
        .expect("xdotool");
    assert!(
        out.status.success(),
        "xdotool {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn press(code: &str) {
    xdotool(&["keydown", code]);
    xdotool(&["keyup", code]);
    pump_for(150);
}

fn x_window(name_args: &[&str]) -> String {
    let mut args = vec!["search", "--onlyvisible"];
    args.extend_from_slice(name_args);
    xdotool(&args).lines().next().unwrap().to_owned()
}

fn cmdline_entry(fx: &Fixture) -> gtk::Entry {
    fn find(w: &gtk::Widget) -> Option<gtk::Entry> {
        if let Some(e) = w.downcast_ref::<gtk::Entry>() {
            return Some(e.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(e) = find(&c) {
                return Some(e);
            }
            child = c.next_sibling();
        }
        None
    }
    find(fx.win.cmdline_slot.upcast_ref()).unwrap()
}

#[test]
fn ui_walkthrough_findings() {
    if Command::new("xdotool").arg("version").output().is_err() || !init() {
        eprintln!("no xdotool or display: skipping");
        return;
    }
    let left = TreeSpec::new()
        .file("alpha.txt", FileSpec::content(b"a"))
        .file("subway.txt", FileSpec::content(b"s"));
    let right = TreeSpec::new().file("x", FileSpec::content(b"x"));
    let theme = theme_from_env();
    let fx = Fixture::new(
        "io.github.mscoder.Ofm.uiwalk",
        left,
        right,
        theme.as_deref(),
    );
    pump_for(500);
    let window = x_window(&["--pid", &std::process::id().to_string()]);
    xdotool(&["windowfocus", &window]);
    pump_until("window active", || fx.win.window.is_active());

    cmdline_keeps_text(&fx);
    quick_search_with_alt(&fx);
    splitter_drags(&fx, &window);
    adwaita_live(&fx);
    compare_dialog_small(&fx, &window);
    many_tabs_narrow(&fx, &window);
    find_window_small(&fx);
}

/// 2: the command line is not selected when the focus comes back.
fn cmdline_keeps_text(fx: &Fixture) {
    let entry = cmdline_entry(fx);
    entry.grab_focus_without_selecting();
    entry.set_text("ls -l");
    entry.set_position(-1);
    pump_for(100);
    // A dialog opens and closes: GTK gives the focus back with grab_focus.
    fx.run(cmd::FILE_MKDIR);
    pump_until("mkdir", || fx.modal_depth() == 1);
    pump_for(200);
    fx.run(cmd::DIALOG_CANCEL);
    pump_until("closed", || fx.modal_depth() == 0);
    pump_for(500);
    press(KEY_X);
    assert_eq!(entry.text(), "ls -lx", "after a dialog");
    // Plain grab_focus with the cursor in the middle keeps the cursor.
    entry.set_position(2);
    GtkWindowExt::set_focus(&fx.win.window, None::<&gtk::Widget>);
    pump_for(100);
    entry.grab_focus();
    pump_for(100);
    press(KEY_X);
    assert_eq!(entry.text(), "lsx -lx", "cursor kept");
    // Ctrl+O twice.
    fx.run(cmd::APP_TERMINAL_TOGGLE);
    pump_for(500);
    fx.run(cmd::APP_TERMINAL_TOGGLE);
    pump_for(500);
    assert_eq!(entry.selection_bounds(), None, "after Ctrl+O twice");
    entry.set_text("");
    GtkWindowExt::set_focus(&fx.win.window, None::<&gtk::Widget>);
    pump_for(100);
}

/// 5: Alt stays held while typing the second letter.
fn quick_search_with_alt(fx: &Fixture) {
    xdotool(&["keydown", ALT_L]);
    press(KEY_S);
    press(KEY_U);
    xdotool(&["keyup", ALT_L]);
    pump_for(200);
    let bar = quicksearch::active_bar(&fx.ctx).unwrap();
    assert!(bar.is_open());
    assert_eq!(bar.text(), "su");
    fx.run(cmd::PANEL_CANCEL);
    pump_for(200);
    assert!(!bar.is_open());
}

/// 3: the divider follows the mouse, stays there and the ratio is what gets saved.
fn splitter_drags(fx: &Fixture, window: &str) {
    let panels = &fx.win.panels;
    let win = &fx.win.window;
    let bounds = panels.compute_bounds(win).unwrap();
    let (sx, sy) = win.surface_transform();
    let geometry = xdotool(&["getwindowgeometry", "--shell", window]);
    let origin = |key: &str| -> f64 {
        geometry
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .unwrap()
            .parse()
            .unwrap()
    };
    let start = panels.position();
    let x = (origin("X=") + sx + f64::from(bounds.x())) as i32 + start;
    let y = (origin("Y=") + sy + f64::from(bounds.y() + bounds.height() / 2.0)) as i32;
    xdotool(&["mousemove", &x.to_string(), &y.to_string()]);
    pump_for(200);
    xdotool(&["mousedown", "1"]);
    pump_for(100);
    for step in 1..=10 {
        xdotool(&["mousemove", &(x + step * 20).to_string(), &y.to_string()]);
        pump_for(50);
    }
    xdotool(&["mouseup", "1"]);
    pump_for(500);
    let dragged = panels.position();
    assert!(dragged >= start + 150, "divider {start} -> {dragged}");
    let state = fx.ctx.ext.get::<LayoutState>().unwrap();
    let expected = f64::from(dragged) / f64::from(panels.width());
    assert!(
        (f64::from(state.ratio()) - expected).abs() < 0.01,
        "ratio {} for {expected}",
        state.ratio()
    );
    fx.shot("splitter-dragged");
    // A resized window keeps the new proportion.
    let ratio = f64::from(state.ratio());
    xdotool(&["windowsize", window, "900", "700"]);
    pump_until("resized", || panels.width() < 950);
    pump_for(500);
    let now = f64::from(panels.position()) / f64::from(panels.width());
    assert!((now - ratio).abs() < 0.02, "{now} vs {ratio}");
    state.set_ratio(0.5);
    xdotool(&["windowsize", window, "1200", "800"]);
    pump_until("restored", || panels.width() > 1150);
    pump_for(300);
}

/// 9: from a forced dark theme to Adwaita without a restart.
fn adwaita_live(fx: &Fixture) {
    let switch = |id: &str| {
        assert!(ofm_app::theme::registry::switch_to(&fx.ctx, id));
        pump_for(800);
    };
    let initial = fx.ctx.theme.theme().id.clone();
    switch("far-blue");
    switch("adwaita");
    let bg = fx.ctx.theme.palette().panel.bg;
    assert!(ofm_app::theme::luminance(bg) > 0.6, "dark panel: {bg:?}");
    fx.shot("adwaita-live");
    // The rest runs in the theme of this run (`OFM_TEST_THEME`).
    switch(&initial);
}

/// Whether `widget` lies completely inside its window.
fn inside(widget: &gtk::Widget) -> bool {
    let root = widget.root().unwrap();
    let b = widget.compute_bounds(&root).unwrap();
    b.x() >= 0.0
        && b.y() >= 0.0
        && b.x() + b.width() <= root.width() as f32
        && b.y() + b.height() <= root.height() as f32
}

/// 7: the buttons of the compare dialog stay on the window.
fn compare_dialog_small(fx: &Fixture, window: &str) {
    xdotool(&["windowsize", window, "577", "400"]);
    pump_until("small", || fx.win.window.width() < 650);
    fx.run(cmd::PANEL_COMPARE_DIRS);
    pump_until("compare", || fx.modal_depth() == 1);
    pump_for(800);
    fx.shot("compare-577x400");
    for name in ["ofm-compare-run", "ofm-compare-cancel"] {
        let b = fx.find(name);
        assert!(b.is_mapped() && inside(&b), "{name} off the window");
    }
    fx.run(cmd::DIALOG_CANCEL);
    pump_until("closed", || fx.modal_depth() == 0);
    pump_for(300);
}

/// 4: ten tabs in a narrow window leave both panels visible.
fn many_tabs_narrow(fx: &Fixture, window: &str) {
    for side in 0..2 {
        fx.ctx.set_active_side(side);
        for _ in 0..9 {
            fx.run(cmd::TAB_NEW);
        }
        settle(&fx.ctx);
    }
    xdotool(&["windowsize", window, "577", "400"]);
    pump_for(800);
    fx.shot("tabs-577x400");
    assert!(
        fx.win.window.width() <= 590,
        "window forced wider: {}",
        fx.win.window.width()
    );
    for view in [&fx.win.left, &fx.win.right] {
        assert!(view.list.is_mapped() && view.list.width() >= 120);
        assert!(view.list.height() >= 60);
        assert!(inside(view.list.upcast_ref()), "panel off the window");
    }
    let bars = fx.ctx.ext.get::<tabs::TabBars>().unwrap();
    for side in 0..2 {
        let bar = bars.bar(side).unwrap();
        assert!(bar.is_visible());
        assert!(bar.active_in_view(), "side {side}: last tab hidden");
        fx.ctx.host(side).set_active(0);
    }
    pump_for(500);
    for side in 0..2 {
        assert!(bars.bar(side).unwrap().active_in_view(), "first tab");
    }
}

/// 8: the Find window shrinks (and scrolls).
fn find_window_small(fx: &Fixture) {
    xdotool(&[
        "windowsize",
        &x_window(&["--pid", &std::process::id().to_string()]),
        "1200",
        "800",
    ]);
    pump_for(300);
    let find = ofm_app::dialogs::find::open(&fx.ctx).unwrap();
    pump_for(800);
    let (min_w, _, _, _) = find.window.measure(gtk::Orientation::Horizontal, -1);
    let (min_h, _, _, _) = find.window.measure(gtk::Orientation::Vertical, -1);
    assert!(min_w <= 577 && min_h <= 400, "minimum {min_w}x{min_h}");
    fx.shot("find-default");
    // At its default size nothing is cut off.
    for name in ["ofm-find-close", "ofm-find-browse", "ofm-find-archives"] {
        let w = find_by_name(find.window.upcast_ref(), name).unwrap();
        assert!(inside(&w), "{name} outside the default window");
    }
    assert!(find.window.width() <= 1100 && find.window.height() <= 690);
    find.window.set_default_size(577, 400);
    pump_until("find small", || find.window.width() <= 590);
    pump_for(500);
    assert!(find.window.height() <= 410);
    fx.shot("find-577x400");
    find.window.close();
    pump_for(200);
    let _ = glib::MainContext::default();
}
