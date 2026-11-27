//! T9.5 spec gaps with the in-process window (no real key events): drive menu (F08), free-space
//! label (F04), mount failure message, F-key bar after a dialog opened, high contrast, and the
//! batch-rename undo menu row. Needs a display and skips itself without one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod fileops_support;

use std::path::PathBuf;

use fileops_support::*;
use gtk::prelude::*;
use gtk::{gio, glib};
use ofm_app::chrome::ChromeState;
use ofm_app::navigation::mount::{self, Target};
use ofm_app::navigation::store::HistoryStore;
use ofm_config::history::Bookmark;
use ofm_core::{Mods, cmd};
use ofm_testkit::tree::{FileSpec, TreeSpec};

#[test]
fn spec_gap_behaviours() {
    if !init() {
        return;
    }
    let left = TreeSpec::new().file("a.txt", FileSpec::content(b"a"));
    let right = TreeSpec::new().file("x", FileSpec::content(b"x"));
    let fx = Fixture::new("io.github.mscoder.Ofm.gaps", left, right, Some("far-blue"));

    free_space_label(&fx);
    drive_menu(&fx);
    mount_failure(&fx);
    fkey_labels_after_a_dialog(&fx);
    high_contrast(&fx);
    large_text(&fx);

    let chrome = fx.ctx.ext.get::<ChromeState>().unwrap();
    let menubar = chrome.menubar.borrow().clone().unwrap();
    assert!(
        menubar
            .row_commands(0)
            .contains(&cmd::FILE_BATCH_RENAME_UNDO)
    );
}

fn close_dialog(fx: &Fixture) {
    fx.run(cmd::DIALOG_CANCEL);
    pump_until("dialog closed", || fx.modal_depth() == 0);
}

/// F04: both panels name the free space of their file system (asked on a worker).
fn free_space_label(fx: &Fixture) {
    for label in [&fx.win.left.space_label, &fx.win.right.space_label] {
        pump_until("free space shown", || label.text().ends_with(" free"));
        assert!(
            label.text().starts_with(|c: char| c.is_ascii_digit()),
            "{}",
            label.text()
        );
    }
}

/// F08: the drive menu lists Home, `/`, the Trash and the bookmarks; the command opens it.
fn drive_menu(fx: &Fixture) {
    let bookmarked = fx.right.path().to_owned();
    HistoryStore::ensure(&fx.ctx).update(|h| {
        h.hotlist.push(Bookmark {
            title: "my bookmark".to_owned(),
            path: Some(bookmarked.to_str().unwrap().to_owned()),
            path_bytes: None,
        });
    });
    let items = mount::collect(&fx.ctx);
    let dir_of = |title: &str| -> PathBuf {
        let item = items
            .iter()
            .find(|i| i.row.title == title)
            .unwrap_or_else(|| panic!("no drive menu row {title}"));
        match &item.target {
            Target::Dir(p) => p.clone(),
            Target::Mount(_) => panic!("{title} is not a directory row"),
        }
    };
    assert_eq!(items[0].row.title, "Home");
    assert_eq!(dir_of("Home"), glib::home_dir());
    assert_eq!(dir_of("Root"), PathBuf::from("/"));
    assert!(dir_of("Trash").ends_with("Trash/files"));
    assert_eq!(dir_of("my bookmark"), bookmarked);

    for (command, side) in [
        (cmd::PANEL_DRIVE_MENU_RIGHT, 1),
        (cmd::PANEL_DRIVE_MENU_LEFT, 0),
    ] {
        fx.run(command);
        assert_eq!(fx.modal_depth(), 1);
        assert_eq!(fx.ctx.active_side(), side);
        close_dialog(fx);
    }
}

/// F08: a failed mount is told to the user; a cancelled or already reported one stays silent.
fn mount_failure(fx: &Fixture) {
    for quiet in [gio::IOErrorEnum::Cancelled, gio::IOErrorEnum::FailedHandled] {
        let error = glib::Error::new(quiet, "quiet");
        mount::report_mount_error(&fx.ctx, "USB stick", &error);
        assert_eq!(fx.modal_depth(), 0, "{quiet:?}");
    }
    let error = glib::Error::new(gio::IOErrorEnum::Failed, "wrong fs type");
    mount::report_mount_error(&fx.ctx, "USB stick", &error);
    assert_eq!(fx.modal_depth(), 1, "no message for a failed mount");
    fx.shot("mount-failed");
    close_dialog(fx);
}

/// A dialog takes the key releases: the bar must not keep the held-modifier labels.
fn fkey_labels_after_a_dialog(fx: &Fixture) {
    let chrome = fx.ctx.ext.get::<ChromeState>().unwrap();
    let bar = chrome.fkeybar.borrow().clone().unwrap();
    let plain = bar.labels();
    bar.set_mods(Mods {
        shift: true,
        ..Mods::default()
    });
    assert_ne!(bar.labels(), plain);
    fx.cursor_to(0, "a.txt");
    fx.run(cmd::FILE_DELETE_PERMANENT);
    pump_until("delete dialog", || fx.modal_depth() == 1);
    assert_eq!(bar.mods(), Mods::default());
    assert_eq!(bar.labels(), plain);
    close_dialog(fx);
}

/// High contrast draws a fixed theme with system colours and keeps the user's choice.
fn high_contrast(fx: &Fixture) {
    let theme = &fx.ctx.theme;
    let far = theme.palette().panel.clone();
    theme.set_high_contrast(true);
    pump_for(200);
    assert_eq!(theme.theme().id, "far-blue", "the choice is kept");
    let drawn = theme.palette();
    assert_eq!(drawn.theme.id, "adwaita");
    assert_ne!(drawn.panel.bg, far.bg);
    let contrast =
        ofm_app::theme::luminance(drawn.panel.bg) - ofm_app::theme::luminance(drawn.panel.fg);
    assert!(contrast.abs() > 0.6, "{contrast}");
    fx.shot("high-contrast");
    theme.set_high_contrast(false);
    pump_for(200);
    assert_eq!(theme.palette().panel, far);
}

/// GNOME's large text (it raises `gtk-xft-dpi` while we run): the lists measure again and
/// show fewer, taller rows in every theme.
fn large_text(fx: &Fixture) {
    let settings = gtk::Settings::default().unwrap();
    let before = settings.gtk_xft_dpi();
    for _ in 0..3 {
        pump_for(300);
        let rows = fx.win.left.list.window().1;
        settings.set_gtk_xft_dpi(144 * 1024);
        pump_until("taller rows", || fx.win.left.list.window().1 < rows);
        fx.shot(&format!("large-text-{}", fx.ctx.theme.theme().id));
        settings.set_gtk_xft_dpi(before);
        pump_until("normal rows", || fx.win.left.list.window().1 == rows);
        fx.run(cmd::APP_THEME_NEXT);
    }
}
