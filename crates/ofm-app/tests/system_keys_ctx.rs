//! `app.system_shortcuts` against the in-memory GSettings backend: the first-start question,
//! keeping, changing, restoring, and a backup that cannot be written. Needs a display and the
//! GNOME schemas, and skips itself without them. It REFUSES to run on the real settings.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod fileops_support;

use fileops_support::*;
use gtk::gio;
use gtk::gio::prelude::*;
use gtk::prelude::*;
use ofm_app::chrome::notice;
use ofm_app::dialogs::system_keys::ask_on_first_start;
use ofm_app::navigation::modal::ModalStack;
use ofm_config::system_keys::ShortcutBackup;
use ofm_core::cmd;
use ofm_testkit::tree::TreeSpec;

const WM: &str = "org.gnome.desktop.wm.keybindings";
const MEDIA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const GNOME: Option<&str> = Some("ubuntu:GNOME");

struct Gnome {
    wm: gio::Settings,
    media: gio::Settings,
}

impl Gnome {
    fn value(&self, key: &str) -> Vec<String> {
        let settings = if key == "terminal" {
            &self.media
        } else {
            &self.wm
        };
        settings.value(key).get().unwrap()
    }

    fn set(&self, key: &str, value: &[&str]) {
        let settings = if key == "terminal" {
            &self.media
        } else {
            &self.wm
        };
        settings.set_value(key, &value.to_variant()).unwrap();
    }

    fn at_default(&self, key: &str) -> bool {
        self.wm.user_value(key).is_none()
    }
}

fn check(fx: &Fixture, schema: &str, key: &str, chord: &str) -> gtk::CheckButton {
    fx.check(&format!("ofm-syskeys-{schema}-{key}-{chord}"))
}

fn open(fx: &Fixture) {
    fx.run(cmd::APP_SYSTEM_SHORTCUTS);
    pump_until("shortcut dialog", || fx.modal_depth() == 1);
}

fn closed(fx: &Fixture) {
    pump_until("dialog closed", || fx.modal_depth() == 0);
}

fn click_and_wait(fx: &Fixture, button: &str, notice_start: &str) {
    notice::show(&fx.ctx, "-");
    fx.button(button).emit_clicked();
    pump_until(notice_start, || {
        notice::last_text(&fx.ctx).is_some_and(|t| t.starts_with(notice_start))
    });
    closed(fx);
}

#[test]
fn system_shortcuts_dialog() {
    if !init() {
        return;
    }
    assert_eq!(
        std::env::var_os("GSETTINGS_BACKEND").as_deref(),
        Some(std::ffi::OsStr::new("memory")),
        "refusing to touch the real settings: run through scripts/guitest.sh"
    );
    let source = gio::SettingsSchemaSource::default();
    if [WM, MEDIA]
        .iter()
        .any(|id| source.as_ref().and_then(|s| s.lookup(id, true)).is_none())
    {
        eprintln!("no GNOME schemas: skipping");
        return;
    }
    let gnome = Gnome {
        wm: gio::Settings::new(WM),
        media: gio::Settings::new(MEDIA),
    };
    gnome.set("panel-run-dialog", &["<Super>r", "<Alt>F2"]);
    gnome.set("terminal", &["<Primary><Alt>t"]);
    assert!(gnome.at_default("begin-move"));
    assert_eq!(gnome.value("begin-move"), ["<Alt>F7"]);
    assert_eq!(gnome.value("begin-resize"), ["<Alt>F8"]);

    let fx = Fixture::new(
        "io.github.mscoder.Ofm.syskeys",
        TreeSpec::new(),
        TreeSpec::new(),
        theme_from_env().as_deref(),
    );
    let backup_file = fx.ctx.paths.system_shortcuts_backup_file();
    let marker = fx.ctx.paths.system_shortcuts_asked_file();
    let backup = || ShortcutBackup::load(&backup_file).unwrap();
    let original = |key: &str| {
        backup()
            .entries
            .iter()
            .find(|e| e.key == key)
            .unwrap_or_else(|| panic!("no backup of {key}"))
            .original
            .clone()
    };
    let run_original = Some(vec!["<Super>r".to_owned(), "<Alt>F2".to_owned()]);

    // Not GNOME: never asked.
    ask_on_first_start(&fx.ctx, Some("KDE"));
    ask_on_first_start(&fx.ctx, None);
    pump_for(300);
    assert_eq!(fx.modal_depth(), 0);
    assert!(!marker.exists());

    // First start: asked; Enter keeps everything.
    ask_on_first_start(&fx.ctx, GNOME);
    pump_until("first question", || fx.modal_depth() == 1);
    pump_until("answer remembered", || marker.exists());
    assert!(check(&fx, WM, "panel-run-dialog", "Alt+F2").is_active());
    assert!(check(&fx, WM, "begin-move", "Alt+F7").is_active());
    assert!(!check(&fx, MEDIA, "terminal", "Ctrl+Alt+T").is_active());
    assert!(!fx.button("ofm-syskeys-restore").is_visible());
    let focused = || {
        let stack = fx.ctx.ext.get::<ModalStack>().unwrap();
        stack.focus_widget().map(|w| w.widget_name())
    };
    pump_until("Keep has the focus", || {
        focused().as_deref() == Some("ofm-syskeys-keep")
    });
    fx.shot("system-keys");
    fx.run(cmd::DIALOG_OK);
    closed(&fx);
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>r", "<Alt>F2"]);
    assert!(gnome.at_default("begin-move"));
    assert!(!backup_file.exists());

    // Asked only once.
    ask_on_first_start(&fx.ctx, GNOME);
    pump_for(500);
    assert_eq!(fx.modal_depth(), 0);

    // The command reopens it; Esc changes nothing.
    open(&fx);
    fx.run(cmd::DIALOG_CANCEL);
    closed(&fx);
    assert!(gnome.at_default("begin-move"));

    // Change the ticked ones: only the conflicting accelerators go.
    open(&fx);
    click_and_wait(&fx, "ofm-syskeys-change", "GNOME shortcuts changed");
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>r"]);
    assert!(gnome.value("begin-move").is_empty());
    assert!(gnome.value("begin-resize").is_empty());
    assert_eq!(gnome.value("terminal"), ["<Primary><Alt>t"]);
    assert_eq!(original("panel-run-dialog"), run_original);
    assert_eq!(original("begin-move"), None);

    // A second change keeps the first original.
    gnome.set("panel-run-dialog", &["<Alt>F2", "<Super>x"]);
    open(&fx);
    assert!(fx.button("ofm-syskeys-restore").is_visible());
    check(&fx, MEDIA, "terminal", "Ctrl+Alt+T").set_active(true);
    fx.shot("system-keys-restore");
    click_and_wait(&fx, "ofm-syskeys-change", "GNOME shortcuts changed");
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>x"]);
    assert!(gnome.value("terminal").is_empty());
    assert_eq!(original("panel-run-dialog"), run_original);

    // Restore leaves what the user changed since, and says so.
    gnome.set("begin-resize", &["<Super>y"]);
    open(&fx);
    fx.button("ofm-syskeys-restore").emit_clicked();
    pump_until("restore done", || {
        gnome.at_default("begin-move") && backup().entries.len() == 2
    });
    pump_until("report", || fx.modal_depth() == 1);
    fx.shot("system-keys-report");
    assert_eq!(gnome.value("begin-resize"), ["<Super>y"]);
    assert_eq!(gnome.value("terminal"), ["<Primary><Alt>t"]);
    // panel-run-dialog was edited by the user between two writes: also left alone.
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>x"]);
    fx.run(cmd::DIALOG_CANCEL);
    closed(&fx);

    // Once the settings are back where OFM can tell, nothing is left to restore.
    gnome.set("begin-resize", &["<Alt>F8"]);
    gnome.set("panel-run-dialog", &["<Super>r", "<Alt>F2"]);
    open(&fx);
    click_and_wait(&fx, "ofm-syskeys-restore", "GNOME shortcuts restored");
    assert!(!backup_file.exists());

    // A plain change and restore: the user value and the default come back.
    gnome.wm.reset("begin-resize");
    open(&fx);
    click_and_wait(&fx, "ofm-syskeys-change", "GNOME shortcuts changed");
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>r"]);
    open(&fx);
    click_and_wait(&fx, "ofm-syskeys-restore", "GNOME shortcuts restored");
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>r", "<Alt>F2"]);
    assert!(!gnome.at_default("panel-run-dialog"));
    assert!(gnome.at_default("begin-move"));
    assert!(gnome.at_default("begin-resize"));
    assert!(!backup_file.exists());

    // No backup, no change.
    std::fs::create_dir_all(&backup_file).unwrap();
    open(&fx);
    fx.button("ofm-syskeys-change").emit_clicked();
    pump_until("failure message", || {
        fx.modal_depth() == 1 && fx.try_find("ofm-syskeys-change").is_none()
    });
    assert_eq!(gnome.value("panel-run-dialog"), ["<Super>r", "<Alt>F2"]);
    assert!(gnome.at_default("begin-move"));
    fx.run(cmd::DIALOG_CANCEL);
    closed(&fx);
}
