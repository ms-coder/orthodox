//! State of the "system shortcuts" dialog, kept in the XDG state directory: the marker that the
//! user was asked, and the backup of the desktop settings OFM changed, so that they can be put
//! back. The backup holds the values from before the FIRST change; later changes never replace
//! them. All functions block: not for the UI thread.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;
use crate::io;

/// One desktop setting OFM changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedShortcut {
    /// Settings schema id.
    pub schema: String,
    /// Key in that schema.
    pub key: String,
    /// The user's value before OFM's first change; `None`: the key was at its default.
    pub original: Option<Vec<String>>,
    /// The value OFM wrote last. A different current value means someone else changed the key.
    pub written: Vec<String>,
    /// Someone changed the key between two writes of OFM: restoring would lose that change.
    #[serde(default)]
    pub user_changed: bool,
}

/// One change about to be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Settings schema id.
    pub schema: String,
    /// Key in that schema.
    pub key: String,
    /// The user's value now; `None`: at default.
    pub user_value: Option<Vec<String>>,
    /// The effective value now.
    pub before: Vec<String>,
    /// The schema's default.
    pub default: Vec<String>,
    /// The value about to be written.
    pub new: Vec<String>,
}

/// What restoring one entry means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restore {
    /// Write this value (`None`: reset the key to its default).
    Write(Option<Vec<String>>),
    /// The key already has its original value.
    Done,
    /// The key was changed by someone else: leave it alone and tell the user.
    Changed,
}

/// The backup file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutBackup {
    /// Changed settings, at most one entry per schema and key.
    #[serde(default, rename = "shortcut")]
    pub entries: Vec<SavedShortcut>,
}

impl SavedShortcut {
    fn original_value<'a>(&'a self, default: &'a [String]) -> &'a [String] {
        self.original.as_deref().unwrap_or(default)
    }

    /// How to restore this entry, given the key's current effective value and its default.
    pub fn restore(&self, current: &[String], default: &[String]) -> Restore {
        if current == self.original_value(default) {
            Restore::Done
        } else if self.user_changed || current != self.written {
            Restore::Changed
        } else {
            Restore::Write(self.original.clone())
        }
    }
}

impl ShortcutBackup {
    /// Read the backup. A missing file is an empty backup; an unreadable or invalid one is an
    /// error, so that it is never overwritten.
    pub fn load(file: &Path) -> Result<Self, ConfigError> {
        match io::read_optional(file)? {
            None => Ok(Self::default()),
            Some(text) => toml::from_str(&text).map_err(|e| ConfigError::Parse {
                path: file.to_path_buf(),
                message: e.to_string(),
            }),
        }
    }

    /// Write the backup atomically; an empty backup removes the file.
    pub fn save(&self, file: &Path) -> Result<(), ConfigError> {
        if !self.entries.is_empty() {
            return io::save_toml(file, self);
        }
        match std::fs::remove_file(file) {
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => Err(ConfigError::Io {
                path: file.to_path_buf(),
                source,
            }),
            _ => Ok(()),
        }
    }

    fn position(&self, schema: &str, key: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.schema == schema && e.key == key)
    }

    /// Note a change before it is made. An existing entry keeps its original value.
    pub fn record(&mut self, change: &Change) {
        let Some(i) = self.position(&change.schema, &change.key) else {
            self.entries.push(SavedShortcut {
                schema: change.schema.clone(),
                key: change.key.clone(),
                original: change.user_value.clone(),
                written: change.new.clone(),
                user_changed: false,
            });
            return;
        };
        let entry = &mut self.entries[i];
        if change.before == entry.original_value(&change.default) {
            entry.user_changed = false;
        } else if change.before != entry.written {
            entry.user_changed = true;
        }
        entry.written.clone_from(&change.new);
    }

    /// A recorded change was not made: the key still has `current`.
    pub fn not_written(&mut self, change: &Change, current: &[String]) {
        let Some(i) = self.position(&change.schema, &change.key) else {
            return;
        };
        if current == self.entries[i].original_value(&change.default) {
            self.entries.remove(i);
        } else {
            self.entries[i].written = current.to_vec();
        }
    }

    /// Forget a setting (it was restored).
    pub fn remove(&mut self, schema: &str, key: &str) {
        if let Some(i) = self.position(schema, key) {
            self.entries.remove(i);
        }
    }
}

/// Whether the user has already been shown the dialog. Blocking.
pub fn was_asked(marker: &Path) -> bool {
    marker.try_exists().unwrap_or(false)
}

/// Remember that the user was shown the dialog.
pub fn set_asked(marker: &Path) -> Result<(), ConfigError> {
    io::atomic_write(marker, "asked\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    fn change(user: Option<&[&str]>, before: &[&str], new: &[&str]) -> Change {
        Change {
            schema: "s".into(),
            key: "k".into(),
            user_value: user.map(v),
            before: v(before),
            default: v(&["a", "b", "c"]),
            new: v(new),
        }
    }

    #[test]
    fn the_original_value_is_never_replaced() {
        let mut b = ShortcutBackup::default();
        b.record(&change(None, &["a", "b", "c"], &["b", "c"]));
        b.record(&change(Some(&["b", "c"]), &["b", "c"], &["c"]));
        assert_eq!(b.entries.len(), 1);
        assert_eq!(b.entries[0].original, None);
        assert_eq!(b.entries[0].written, v(&["c"]));
        assert!(!b.entries[0].user_changed);
        let default = v(&["a", "b", "c"]);
        assert_eq!(
            b.entries[0].restore(&v(&["c"]), &default),
            Restore::Write(None)
        );
        assert_eq!(b.entries[0].restore(&default, &default), Restore::Done);
        assert_eq!(b.entries[0].restore(&v(&["x"]), &default), Restore::Changed);
    }

    #[test]
    fn a_user_edit_between_two_writes_is_not_restored_over() {
        let mut b = ShortcutBackup::default();
        b.record(&change(Some(&["a", "z"]), &["a", "z"], &["z"]));
        b.record(&change(Some(&["z", "mine"]), &["z", "mine"], &["mine"]));
        assert_eq!(b.entries[0].original, Some(v(&["a", "z"])));
        let default = v(&["a", "b", "c"]);
        assert_eq!(
            b.entries[0].restore(&v(&["mine"]), &default),
            Restore::Changed
        );
    }

    #[test]
    fn a_failed_write_leaves_no_false_entry() {
        let mut b = ShortcutBackup::default();
        let first = change(None, &["a", "b", "c"], &["b", "c"]);
        b.record(&first);
        b.not_written(&first, &first.before);
        assert!(b.entries.is_empty());
        b.record(&first);
        let second = change(Some(&["b", "c"]), &["b", "c"], &["c"]);
        b.record(&second);
        b.not_written(&second, &second.before);
        assert_eq!(b.entries[0].written, v(&["b", "c"]));
    }

    #[test]
    fn file_round_trip_and_refusal_of_a_broken_file() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("state/backup.toml");
        assert_eq!(
            ShortcutBackup::load(&file).unwrap(),
            ShortcutBackup::default()
        );
        let mut b = ShortcutBackup::default();
        b.record(&change(None, &["a"], &[]));
        b.record(&Change {
            key: "other".into(),
            ..change(Some(&[]), &[], &["x"])
        });
        b.save(&file).unwrap();
        assert_eq!(ShortcutBackup::load(&file).unwrap(), b);
        ShortcutBackup::default().save(&file).unwrap();
        assert!(!file.exists());
        std::fs::write(&file, "not toml [").unwrap();
        assert!(ShortcutBackup::load(&file).is_err());

        let marker = d.path().join("state/asked");
        assert!(!was_asked(&marker));
        set_asked(&marker).unwrap();
        assert!(was_asked(&marker));
    }
}
