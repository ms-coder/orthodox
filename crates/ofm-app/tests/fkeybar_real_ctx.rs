//! F-key bar modifier state (F32) with REAL X input: `xdotool` presses raw key codes and clicks
//! the cells of the in-process window. A label that lags or sticks must never decide what a click
//! runs. Needs a display and `xdotool`; skips itself without them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod fileops_support;

use std::process::Command;
use std::rc::Rc;

use fileops_support::*;
use gtk::prelude::*;
use ofm_app::chrome::{ChromeState, FKeyBar};
use ofm_core::{Mods, cmd};
use ofm_testkit::tree::{FileSpec, TreeSpec};

const SHIFT_L: &str = "50";
const SHIFT_R: &str = "62";
const CTRL_L: &str = "37";
const CTRL_R: &str = "105";
const ALT_L: &str = "64";
const KEY_F2: &str = "68";

struct Ui {
    fx: Fixture,
    bar: Rc<FKeyBar>,
    window: String,
    /// Another application's window.
    other: String,
}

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

impl Ui {
    fn down(&self, code: &str) {
        xdotool(&["keydown", code]);
        pump_for(150);
    }

    fn up(&self, code: &str) {
        xdotool(&["keyup", code]);
        pump_for(150);
    }

    fn focus_app(&self) {
        xdotool(&["windowfocus", &self.window]);
        pump_until("window active", || self.fx.win.window.is_active());
        pump_for(100);
    }

    /// Give the input focus away, as switching to another app does.
    fn focus_elsewhere(&self) {
        xdotool(&["windowfocus", &self.other]);
        pump_until("window inactive", || !self.fx.win.window.is_active());
        pump_for(100);
    }

    /// Centre of cell `n` in screen coordinates.
    fn cell_xy(&self, n: usize) -> (i32, i32) {
        let window = &self.fx.win.window;
        let button = self.bar.button(n).unwrap();
        let b = button.compute_bounds(window).unwrap();
        let (sx, sy) = window.surface_transform();
        let geometry = xdotool(&["getwindowgeometry", "--shell", &self.window]);
        let origin = |key: &str| -> f64 {
            geometry
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .unwrap()
                .parse()
                .unwrap()
        };
        (
            (origin("X=") + sx + f64::from(b.x() + b.width() / 2.0)) as i32,
            (origin("Y=") + sy + f64::from(b.y() + b.height() / 2.0)) as i32,
        )
    }

    fn hover(&self, n: usize) {
        let (x, y) = self.cell_xy(n);
        xdotool(&["mousemove", &x.to_string(), &(y - 1).to_string()]);
        xdotool(&["mousemove", &x.to_string(), &y.to_string()]);
        pump_for(150);
    }

    fn click_here(&self) {
        xdotool(&["mousedown", "1"]);
        pump_for(50);
        xdotool(&["mouseup", "1"]);
        pump_for(250);
    }

    fn close_dialog(&self) {
        self.fx.run(cmd::DIALOG_CANCEL);
        pump_until("dialog closed", || self.fx.modal_depth() == 0);
        pump_for(300);
    }

    fn assert_plain(&self, what: &str) {
        assert_eq!(self.bar.mods(), Mods::default(), "{what}");
    }
}

fn shift() -> Mods {
    Mods {
        shift: true,
        ..Mods::default()
    }
}

fn ctrl() -> Mods {
    Mods {
        ctrl: true,
        ..Mods::default()
    }
}

fn alt() -> Mods {
    Mods {
        alt: true,
        ..Mods::default()
    }
}

#[test]
fn fkey_bar_modifiers() {
    if Command::new("xdotool").arg("version").output().is_err() || !init() {
        eprintln!("no xdotool or display: skipping");
        return;
    }
    let left = TreeSpec::new().file("a.txt", FileSpec::content(b"a"));
    let right = TreeSpec::new().file("x", FileSpec::content(b"x"));
    let fx = Fixture::new("io.github.mscoder.Ofm.fkeys", left, right, Some("far-blue"));
    let chrome = fx.ctx.ext.get::<ChromeState>().unwrap();
    let bar = chrome.fkeybar.borrow().clone().unwrap();
    pump_for(500);
    let pid = std::process::id().to_string();
    let window = xdotool(&["search", "--onlyvisible", "--pid", &pid])
        .lines()
        .next()
        .unwrap()
        .to_owned();
    let elsewhere = gtk::Window::builder()
        .title("ofm-test-elsewhere")
        .default_width(100)
        .default_height(100)
        .build();
    elsewhere.present();
    pump_for(500);
    let other = xdotool(&["search", "--onlyvisible", "--name", "ofm-test-elsewhere"])
        .trim()
        .to_owned();
    let ui = Ui {
        fx,
        bar,
        window,
        other,
    };
    ui.focus_app();
    ui.fx.cursor_to(0, "a.txt");

    held_and_released(&ui);
    both_sides(&ui);
    focus_changes(&ui);
    dialogs_and_menu(&ui);
    clicks(&ui);
}

/// The bar follows the key while it is held, not one event later.
fn held_and_released(ui: &Ui) {
    for (code, mods) in [
        (SHIFT_L, shift()),
        (SHIFT_R, shift()),
        (CTRL_L, ctrl()),
        (CTRL_R, ctrl()),
        (ALT_L, alt()),
    ] {
        ui.down(code);
        assert_eq!(ui.bar.mods(), mods, "key {code} held");
        ui.up(code);
        ui.assert_plain(&format!("key {code} released"));
    }
}

fn both_sides(ui: &Ui) {
    ui.down(SHIFT_L);
    ui.down(SHIFT_R);
    ui.up(SHIFT_L);
    assert_eq!(ui.bar.mods(), shift(), "right Shift still held");
    ui.up(SHIFT_R);
    ui.assert_plain("both released");
    ui.down(CTRL_L);
    ui.down(SHIFT_L);
    assert!(ui.bar.mods().ctrl && ui.bar.mods().shift);
    ui.up(CTRL_L);
    assert_eq!(ui.bar.mods(), shift());
    ui.up(SHIFT_L);
    ui.assert_plain("combination released");
}

fn focus_changes(ui: &Ui) {
    // Ctrl pressed elsewhere, released in OFM.
    ui.focus_elsewhere();
    ui.down(CTRL_L);
    ui.focus_app();
    ui.up(CTRL_L);
    ui.assert_plain("Ctrl from elsewhere");
    // The release is never delivered to OFM.
    ui.down(ALT_L);
    assert_eq!(ui.bar.mods(), alt());
    ui.focus_elsewhere();
    ui.assert_plain("deactivated");
    ui.up(ALT_L);
    ui.focus_app();
    ui.assert_plain("activated again");
}

fn dialogs_and_menu(ui: &Ui) {
    // Shift+F2 opens "compare directories", which takes the releases.
    ui.down(SHIFT_L);
    ui.down(KEY_F2);
    pump_until("compare dialog", || ui.fx.modal_depth() == 1);
    ui.up(KEY_F2);
    ui.up(SHIFT_L);
    ui.assert_plain("dialog open");
    ui.close_dialog();
    ui.assert_plain("dialog closed");

    // The menu takes the keyboard.
    ui.down(SHIFT_L);
    ui.fx.run(cmd::APP_MENU);
    pump_for(400);
    ui.assert_plain("menu open");
    ui.up(SHIFT_L);
    ui.fx.run(cmd::APP_MENU);
    pump_for(400);
    ui.assert_plain("menu closed");
    ui.focus_app();
}

/// A click runs what the keyboard says NOW, whatever the labels show.
fn clicks(ui: &Ui) {
    let plain = ui.bar.labels();
    // Tap Shift, then click "8": the walkthrough opened permanent delete here.
    ui.down(SHIFT_L);
    ui.up(SHIFT_L);
    assert_eq!(ui.bar.labels(), plain);
    ui.hover(8);
    ui.click_here();
    assert_eq!(ui.bar.last_click(), Some(cmd::FILE_DELETE), "after a tap");
    pump_until("delete dialog", || ui.fx.modal_depth() == 1);
    ui.close_dialog();

    // A stale label (a release that was never delivered), pointer already on the cell.
    ui.hover(8);
    ui.bar.set_mods(shift());
    assert_ne!(ui.bar.labels(), plain);
    ui.click_here();
    assert_eq!(ui.bar.last_click(), Some(cmd::FILE_DELETE), "stale label");
    pump_until("delete dialog", || ui.fx.modal_depth() == 1);
    ui.close_dialog();

    // Moving the pointer over the bar repairs a stale label.
    ui.bar.set_mods(alt());
    ui.hover(3);
    assert_eq!(ui.bar.labels(), plain);

    // A really held Shift still selects the variant.
    ui.down(SHIFT_L);
    ui.hover(8);
    assert_eq!(ui.bar.mods(), shift());
    ui.click_here();
    assert_eq!(
        ui.bar.last_click(),
        Some(cmd::FILE_DELETE_PERMANENT),
        "Shift held"
    );
    pump_until("permanent delete dialog", || ui.fx.modal_depth() == 1);
    ui.up(SHIFT_L);
    ui.close_dialog();
    ui.assert_plain("after the dialog");
    assert!(ui.fx.left.path().join("a.txt").exists());

    // Without a pointer event (assistive technology) the plain command runs.
    ui.bar.set_mods(shift());
    ui.bar.click(8);
    assert_eq!(ui.bar.last_click(), Some(cmd::FILE_DELETE));
    pump_until("delete dialog", || ui.fx.modal_depth() == 1);
    ui.close_dialog();
}
