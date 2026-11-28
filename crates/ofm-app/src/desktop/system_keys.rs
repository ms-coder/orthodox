//! The GSettings side of `app.system_shortcuts`: read GNOME's keybindings, remove accelerators
//! that take keys from OFM, and put them back. Every schema and key is looked up in the schema
//! source first (GSettings aborts the process on a missing one). `gio::Settings` is used on the
//! main thread (reads come from memory); the backup file and `sync` run on workers.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gtk::gio;
use gtk::gio::prelude::*;
use ofm_config::Keymap;
use ofm_config::system_keys::{Change, Restore, SavedShortcut, ShortcutBackup};
use ofm_core::KeyChord;
use ofm_core::commands::ALL;
use ofm_core::system_keys::{ShortcutConflict, SystemBinding, find_conflicts, without_chords};
use ofm_vfs::pool::IoPool;

use crate::i18n::tr;
use crate::wiring;

/// The schemas that hold desktop-wide shortcuts. Custom keybindings (relocatable schemas) are
/// not looked at.
const SCHEMAS: [&str; 5] = [
    "org.gnome.desktop.wm.keybindings",
    "org.gnome.shell.keybindings",
    "org.gnome.mutter.keybindings",
    "org.gnome.mutter.wayland.keybindings",
    "org.gnome.settings-daemon.plugins.media-keys",
];

/// What was done, and what the user has to be told.
#[derive(Debug, Default)]
pub struct Report {
    /// Settings changed (or restored).
    pub done: usize,
    /// One line per setting that was not handled.
    pub problems: Vec<String>,
}

/// One existing list-of-strings key.
struct Setting {
    settings: gio::Settings,
    schema: gio::SettingsSchema,
    key: String,
}

fn schema(id: &str) -> Option<gio::SettingsSchema> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(id, true)?;
    schema.path().is_some().then_some(schema) // relocatable schemas need a path
}

impl Setting {
    fn open(schema_id: &str, key: &str) -> Option<Setting> {
        let schema = schema(schema_id)?;
        if !schema.has_key(key)
            || schema.key(key).value_type() != *<Vec<String>>::static_variant_type()
        {
            return None;
        }
        let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
        Some(Setting {
            settings,
            schema,
            key: key.to_owned(),
        })
    }

    fn value(&self) -> Vec<String> {
        let value = self.settings.value(&self.key);
        value.get().unwrap_or_default()
    }

    fn user_value(&self) -> Option<Vec<String>> {
        self.settings.user_value(&self.key).and_then(|v| v.get())
    }

    fn default_value(&self) -> Vec<String> {
        self.settings
            .default_value(&self.key)
            .and_then(|v| v.get())
            .unwrap_or_default()
    }

    /// Write `value`, or reset to the default for `None`. `false`: the key is not writable.
    fn write(&self, value: Option<&[String]>) -> bool {
        if !self.settings.is_writable(&self.key) {
            return false;
        }
        match value {
            Some(v) => self.settings.set_value(&self.key, &v.to_variant()).is_ok(),
            None => {
                self.settings.reset(&self.key);
                true
            }
        }
    }

    /// Whether a [`write`](Self::write) of `value` took effect.
    fn holds(&self, value: Option<&[String]>) -> bool {
        match value {
            Some(v) => self.value() == v,
            None => self.user_value().is_none(),
        }
    }

    fn summary(&self) -> Option<String> {
        self.schema.key(&self.key).summary().map(|s| s.to_string())
    }
}

/// What GNOME does with a key: the schema's summary, else the key name in words.
pub fn describe(schema_id: &str, key: &str) -> String {
    Setting::open(schema_id, key)
        .and_then(|s| s.summary())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| key.replace('-', " "))
}

/// All accelerator lists of the schemas that exist on this system.
fn read_system() -> Vec<SystemBinding> {
    let mut out = Vec::new();
    for id in SCHEMAS {
        let Some(found) = schema(id) else { continue };
        for key in found.list_keys() {
            if let Some(setting) = Setting::open(id, &key) {
                out.push(SystemBinding {
                    schema: id.to_owned(),
                    key: key.to_string(),
                    accelerators: setting.value(),
                });
            }
        }
    }
    out
}

/// The desktop shortcuts that take keys `keymap` binds (in any context).
pub fn conflicts(keymap: &Keymap) -> Vec<ShortcutConflict> {
    let bound: Vec<(KeyChord, ofm_core::CommandId)> = ALL
        .iter()
        .flat_map(|info| {
            keymap
                .chords_for(info.id)
                .into_iter()
                .map(|(_, chord)| (chord, info.id))
        })
        .collect();
    find_conflicts(&read_system(), &bound)
}

/// Run `work` on the I/O pool and wait for its result.
pub async fn on_worker<T: Send + 'static>(
    pool: &IoPool,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let rx = wiring::run_on_pool(pool, move |tx| {
        let _ = tx.send_blocking(work());
    });
    rx.recv()
        .await
        .map_err(|_| tr("The background task failed.").to_owned())
}

/// Load the backup, let `edit` change it and save it, all on a worker.
async fn update_backup(
    pool: &IoPool,
    file: PathBuf,
    edit: impl FnOnce(&mut ShortcutBackup) + Send + 'static,
) -> Result<(), String> {
    on_worker(pool, move || {
        let mut backup = ShortcutBackup::load(&file)?;
        edit(&mut backup);
        backup.save(&file)
    })
    .await?
    .map_err(|e| e.to_string())
}

fn problem(schema_id: &str, key: &str, what: &str) -> String {
    format!("{} ({schema_id} {key}): {what}", describe(schema_id, key))
}

/// Remove the chosen chords from their settings. The previous values are saved in `file` first;
/// `Err` means that this failed and nothing was changed.
pub async fn apply(
    pool: IoPool,
    file: PathBuf,
    chosen: Vec<ShortcutConflict>,
) -> Result<Report, String> {
    let mut report = Report::default();
    let mut by_key: BTreeMap<(String, String), Vec<KeyChord>> = BTreeMap::new();
    for c in chosen {
        by_key.entry((c.schema, c.key)).or_default().push(c.chord);
    }
    let mut plan: Vec<(Setting, Change)> = Vec::new();
    for ((schema_id, key), chords) in by_key {
        let Some(setting) = Setting::open(&schema_id, &key) else {
            report
                .problems
                .push(problem(&schema_id, &key, tr("the setting does not exist")));
            continue;
        };
        if !setting.settings.is_writable(&key) {
            report
                .problems
                .push(problem(&schema_id, &key, tr("the setting is locked")));
            continue;
        }
        let before = setting.value();
        let new = without_chords(&before, &chords);
        if new == before {
            continue;
        }
        let change = Change {
            schema: schema_id,
            key,
            user_value: setting.user_value(),
            before,
            default: setting.default_value(),
            new,
        };
        plan.push((setting, change));
    }
    if plan.is_empty() {
        return Ok(report);
    }

    let changes: Vec<Change> = plan.iter().map(|(_, c)| c.clone()).collect();
    update_backup(&pool, file.clone(), move |backup| {
        changes.iter().for_each(|c| backup.record(c));
    })
    .await?;

    let written: Vec<bool> = plan
        .iter()
        .map(|(s, c)| s.value() == c.before && s.write(Some(&c.new)))
        .collect();
    if let Err(e) = on_worker(&pool, gio::Settings::sync).await {
        report.problems.push(e); // settings were already set: keep going and verify
    }

    let mut failed: Vec<(Change, Vec<String>)> = Vec::new();
    for ((setting, change), written) in plan.into_iter().zip(written) {
        if written && setting.holds(Some(&change.new)) {
            report.done += 1;
        } else {
            report.problems.push(problem(
                &change.schema,
                &change.key,
                tr("could not be changed"),
            ));
            let current = setting.value();
            failed.push((change, current));
        }
    }
    if !failed.is_empty()
        && let Err(e) = update_backup(&pool, file, move |backup| {
            failed
                .iter()
                .for_each(|(c, current)| backup.not_written(c, current));
        })
        .await
    {
        report.problems.push(e);
    }
    Ok(report)
}

fn changed_since(entry: &SavedShortcut) -> String {
    let original = match &entry.original {
        None => tr("GNOME's default").to_owned(),
        Some(v) if v.is_empty() => tr("no shortcut").to_owned(),
        Some(v) => v.join(", "),
    };
    problem(
        &entry.schema,
        &entry.key,
        &format!(
            "{} {original}",
            tr("changed after OFM edited it, so it was left as it is. Before OFM:")
        ),
    )
}

/// Put the saved values back. A setting someone changed in the meantime is not touched and is
/// listed in the report; its backup is kept.
pub async fn restore(pool: IoPool, file: PathBuf) -> Result<Report, String> {
    let load_from = file.clone();
    let backup = on_worker(&pool, move || ShortcutBackup::load(&load_from))
        .await?
        .map_err(|e| e.to_string())?;
    let mut report = Report::default();
    let mut forget: Vec<(String, String)> = Vec::new();
    let mut plan: Vec<(Setting, SavedShortcut, Option<Vec<String>>, bool)> = Vec::new();
    for entry in backup.entries {
        let Some(setting) = Setting::open(&entry.schema, &entry.key) else {
            report.problems.push(problem(
                &entry.schema,
                &entry.key,
                tr("the setting does not exist"),
            ));
            continue;
        };
        match entry.restore(&setting.value(), &setting.default_value()) {
            Restore::Done => forget.push((entry.schema, entry.key)),
            Restore::Changed => report.problems.push(changed_since(&entry)),
            Restore::Write(value) => {
                let written = setting.write(value.as_deref());
                plan.push((setting, entry, value, written));
            }
        }
    }
    if let Err(e) = on_worker(&pool, gio::Settings::sync).await {
        report.problems.push(e); // settings were already set: keep going and verify
    }
    for (setting, entry, value, written) in plan {
        if written && setting.holds(value.as_deref()) {
            report.done += 1;
            forget.push((entry.schema, entry.key));
        } else {
            report.problems.push(problem(
                &entry.schema,
                &entry.key,
                tr("could not be restored"),
            ));
        }
    }
    let saved = update_backup(&pool, file, move |backup| {
        forget.iter().for_each(|(s, k)| backup.remove(s, k));
    })
    .await;
    report.problems.extend(saved.err()); // the settings are restored all the same
    Ok(report)
}
