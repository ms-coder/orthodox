//! `app.system_shortcuts`: the GNOME shortcuts that take keys from OFM, with a check box each.
//! "Change selected" removes them from GNOME's settings (`desktop::system_keys`), "Restore"
//! puts them back. Enter and Esc change nothing unless a button has the focus. The first start
//! on GNOME shows the dialog once.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use ofm_config::system_keys::{ShortcutBackup, set_asked, was_asked};
use ofm_core::cmd;
use ofm_core::system_keys::ShortcutConflict;

use crate::context::AppContext;
use crate::desktop::system_keys::{self, Report, on_worker};
use crate::dispatch::CommandRegistry;
use crate::i18n::tr;
use crate::jobs::ui;
use crate::navigation::modal;

/// Set while the dialog is loading or shown, and while settings are being written.
#[derive(Default)]
struct State {
    busy: Cell<bool>,
}

/// Register `app.system_shortcuts`.
pub fn install_commands(reg: &mut CommandRegistry) {
    reg.register(cmd::APP_SYSTEM_SHORTCUTS, open);
}

/// Create the module state.
pub fn install_state(ctx: &Rc<AppContext>) {
    ctx.ext.insert(Rc::new(State::default()));
}

/// Whether `XDG_CURRENT_DESKTOP` names GNOME (`ubuntu:GNOME`).
fn is_gnome(desktop: &str) -> bool {
    desktop.split(':').any(|d| d.eq_ignore_ascii_case("GNOME"))
}

/// Show the dialog (the command).
fn open(ctx: &Rc<AppContext>) {
    show(ctx, false);
}

/// At the first start on GNOME with conflicting shortcuts, ask once. `desktop` is
/// `XDG_CURRENT_DESKTOP`. Not asked when the user opted into the shortcut inhibit instead.
pub fn ask_on_first_start(ctx: &Rc<AppContext>, desktop: Option<&str>) {
    if desktop.is_some_and(is_gnome) && !ctx.config.borrow().general.inhibit_system_shortcuts {
        show(ctx, true);
    }
}

fn show(ctx: &Rc<AppContext>, first_start: bool) {
    let Some(state) = ctx.ext.get::<State>() else {
        return;
    };
    if state.busy.replace(true) {
        return;
    }
    let ctx = Rc::clone(ctx);
    glib::spawn_future_local(async move {
        let pool = ctx.services.pool.clone();
        let backup = ctx.paths.system_shortcuts_backup_file();
        let marker = ctx.paths.system_shortcuts_asked_file();
        let asked_file = marker.clone();
        let loaded = on_worker(&pool, move || {
            let asked = first_start && was_asked(&asked_file);
            (asked, ShortcutBackup::load(&backup))
        })
        .await;
        let (asked, backup) = match loaded {
            Ok(v) => v,
            Err(e) => {
                state.busy.set(false);
                ui::message(&ctx, tr("System shortcuts"), &e);
                return;
            }
        };
        let conflicts = system_keys::conflicts(&ctx.keymap.borrow());
        // Never on top of another dialog; ask again at the next start instead.
        if first_start && (asked || conflicts.is_empty() || ctx.modal_open()) {
            state.busy.set(false);
            return;
        }
        let (has_backup, error) = match backup {
            Ok(b) => (!b.entries.is_empty(), None),
            Err(e) => (false, Some(e.to_string())),
        };
        if !present(&ctx, &conflicts, has_backup, error.as_deref()) {
            state.busy.set(false);
            return;
        }
        if first_start {
            match on_worker(&pool, move || set_asked(&marker)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!("cannot remember the shortcut question: {e}"),
                Err(e) => tracing::warn!("{e}"),
            }
        }
    });
}

fn wrapped(text: &str) -> gtk::Label {
    let label = ui::label(text);
    label.set_max_width_chars(70);
    label
}

/// The check box of one conflict: the chord, then what GNOME and OFM do with it.
fn row(conflict: &ShortcutConflict) -> gtk::CheckButton {
    let chord = conflict.chord.to_string();
    let gnome = format!(
        "GNOME: {}",
        system_keys::describe(&conflict.schema, &conflict.key)
    );
    let titles: Vec<&str> = conflict
        .commands
        .iter()
        .filter_map(|c| c.info())
        .map(|i| tr(i.title))
        .collect();
    let ofm = format!("OFM: {}", titles.join(", "));

    let name = gtk::Label::builder()
        .label(&chord)
        .xalign(0.0)
        .yalign(0.0)
        .width_chars(14)
        .css_classes(["heading"])
        .build();
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 0);
    texts.append(&wrapped(&gnome));
    texts.append(&wrapped(&ofm));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&name);
    content.append(&texts);

    let check = gtk::CheckButton::new();
    check.set_child(Some(&content));
    check.set_active(conflict.is_function_key());
    check.set_widget_name(&format!(
        "ofm-syskeys-{}-{}-{chord}",
        conflict.schema, conflict.key
    ));
    check.update_property(&[gtk::accessible::Property::Label(&format!(
        "{chord}. {gnome}. {ofm}"
    ))]);
    check
}

/// Build and show the dialog; `false` when it could not be shown.
fn present(
    ctx: &Rc<AppContext>,
    conflicts: &[ShortcutConflict],
    has_backup: bool,
    backup_error: Option<&str>,
) -> bool {
    let dialog = adw::Dialog::new();
    dialog.set_title(tr("System shortcuts"));
    dialog.set_content_width(640);
    let column = modal::padded_column(10);

    let mut checks: Vec<(gtk::CheckButton, ShortcutConflict)> = Vec::new();
    if conflicts.is_empty() {
        column.append(&wrapped(tr("No GNOME shortcut takes a key from OFM.")));
    } else {
        column.append(&wrapped(tr(
            "GNOME uses these keys itself, so they never reach OFM.",
        )));
        column.append(&wrapped(tr(
            "\"Change selected\" removes the ticked keys from GNOME's settings. This changes your whole desktop, for every program, permanently.",
        )));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        for conflict in conflicts {
            let check = row(conflict);
            list.append(&check);
            checks.push((check, conflict.clone()));
        }
        column.append(&list);
    }
    if !conflicts.is_empty() || has_backup {
        let chord = ctx
            .keymap
            .borrow()
            .chords_for(cmd::APP_SYSTEM_SHORTCUTS)
            .first()
            .map_or_else(String::new, |(_, c)| format!(", {c}"));
        column.append(&ui::caption(&format!(
            "{} ({}{chord}) {}",
            tr("To undo, open this dialog again"),
            tr("Options menu"),
            tr("and choose \"Restore GNOME shortcuts\", or reset the key in GNOME Settings, Keyboard.")
        )));
    }
    if let Some(error) = backup_error {
        let label = ui::error_label();
        ui::set_error(
            &label,
            Some(&format!("{} {error}", tr("The backup cannot be read:"))),
        );
        column.append(&label);
    }

    let restore = ui::button(tr("_Restore GNOME shortcuts"));
    restore.set_widget_name("ofm-syskeys-restore");
    restore.set_visible(has_backup);
    let keep = ui::button(if conflicts.is_empty() {
        tr("Cl_ose")
    } else {
        tr("_Keep GNOME shortcuts")
    });
    keep.set_widget_name("ofm-syskeys-keep");
    let change = ui::button(tr("_Change selected"));
    change.set_widget_name("ofm-syskeys-change");
    change.set_visible(!conflicts.is_empty());
    let buttons = ui::button_row(&[&restore, &keep, &change]);
    dialog.set_child(Some(&modal::with_header(&modal::scrollable(
        &column, &buttons,
    ))));
    dialog.set_default_widget(Some(&keep));
    dialog.set_focus(Some(&keep));

    // "Change selected" needs a tick.
    let ticked = Rc::new(Cell::new(
        checks.iter().filter(|(c, _)| c.is_active()).count(),
    ));
    change.set_sensitive(ticked.get() > 0);
    for (check, _) in &checks {
        let (ticked, change) = (Rc::clone(&ticked), change.downgrade());
        check.connect_toggled(move |c| {
            ticked.set(if c.is_active() {
                ticked.get() + 1
            } else {
                ticked.get().saturating_sub(1)
            });
            if let Some(change) = change.upgrade() {
                change.set_sensitive(ticked.get() > 0);
            }
        });
    }

    let weak = dialog.downgrade();
    keep.connect_clicked(move |_| {
        if let Some(d) = weak.upgrade() {
            d.close();
        }
    });
    // `busy` ends with the dialog, unless an action took over (it clears it when done).
    let acting = Rc::new(Cell::new(false));
    {
        let (weak, ctx, acting) = (dialog.downgrade(), Rc::downgrade(ctx), Rc::clone(&acting));
        change.connect_clicked(move |_| {
            let chosen: Vec<ShortcutConflict> = checks
                .iter()
                .filter(|(c, _)| c.is_active())
                .map(|(_, conflict)| conflict.clone())
                .collect();
            if let Some(ctx) = ctx.upgrade() {
                acting.set(true);
                run(&ctx, Action::Change(chosen));
            }
            if let Some(d) = weak.upgrade() {
                d.close();
            }
        });
    }
    {
        let (weak, ctx, acting) = (dialog.downgrade(), Rc::downgrade(ctx), Rc::clone(&acting));
        restore.connect_clicked(move |_| {
            if let Some(ctx) = ctx.upgrade() {
                acting.set(true);
                run(&ctx, Action::Restore);
            }
            if let Some(d) = weak.upgrade() {
                d.close();
            }
        });
    }
    {
        let ctx = Rc::downgrade(ctx);
        dialog.connect_closed(move |_| {
            if !acting.get()
                && let Some(state) = ctx.upgrade().and_then(|c| c.ext.get::<State>())
            {
                state.busy.set(false);
            }
        });
    }

    let ctx_ok = Rc::clone(ctx);
    modal::present(ctx, &dialog, move || {
        // Enter presses the focused button; anywhere else it keeps GNOME's shortcuts.
        !ui::activate_focused_button(&ctx_ok)
    })
}

enum Action {
    Change(Vec<ShortcutConflict>),
    Restore,
}

/// Change or restore, then say what happened.
fn run(ctx: &Rc<AppContext>, action: Action) {
    let ctx = Rc::clone(ctx);
    glib::spawn_future_local(async move {
        let pool = ctx.services.pool.clone();
        let file = ctx.paths.system_shortcuts_backup_file();
        let (result, done, failed) = match action {
            Action::Change(chosen) => (
                system_keys::apply(pool, file, chosen).await,
                tr("GNOME shortcuts changed:"),
                tr("Nothing was changed, because the previous values could not be saved."),
            ),
            Action::Restore => (
                system_keys::restore(pool, file).await,
                tr("GNOME shortcuts restored:"),
                tr("The shortcuts could not be restored."),
            ),
        };
        if let Some(state) = ctx.ext.get::<State>() {
            state.busy.set(false);
        }
        report(&ctx, result, done, failed);
    });
}

fn report(ctx: &Rc<AppContext>, result: Result<Report, String>, done: &str, failed: &str) {
    let title = tr("System shortcuts");
    match result {
        Err(e) => ui::message(ctx, title, &format!("{failed}\n{e}")),
        Ok(r) if r.problems.is_empty() => {
            crate::chrome::notice::show(ctx, &format!("{done} {}", r.done));
        }
        Ok(r) => ui::message(
            ctx,
            title,
            &format!("{done} {}\n\n{}", r.done, r.problems.join("\n")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_desktops() {
        assert!(is_gnome("GNOME"));
        assert!(is_gnome("ubuntu:GNOME"));
        assert!(is_gnome("GNOME-Classic:GNOME"));
        assert!(!is_gnome("KDE"));
        assert!(!is_gnome(""));
    }
}
