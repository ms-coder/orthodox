//! Desktop shortcuts that take keys away from OFM: parsing of GTK accelerator strings (as stored
//! in GSettings) and matching them against the chords of a keymap. Pure logic; reading and
//! writing the settings is the UI's job.

use crate::command::CommandId;
use crate::keychord::{Key, KeyChord, Mods};

/// One desktop setting that holds accelerators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemBinding {
    /// Settings schema id.
    pub schema: String,
    /// Key in that schema.
    pub key: String,
    /// Accelerator strings, e.g. `<Alt>F2`.
    pub accelerators: Vec<String>,
}

/// One chord that a desktop setting takes away from OFM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConflict {
    /// Settings schema id.
    pub schema: String,
    /// Key in that schema.
    pub key: String,
    /// The chord both sides use.
    pub chord: KeyChord,
    /// OFM commands bound to the chord, in the order given, without repeats.
    pub commands: Vec<CommandId>,
}

impl ShortcutConflict {
    /// Whether the chord is built on a function key (the keys an orthodox file manager lives on).
    pub fn is_function_key(&self) -> bool {
        matches!(self.chord.key, Key::F(_))
    }

    /// Whether the dialog should offer this conflict already ticked: function keys, except the
    /// desktop's "close window" (taking it away would affect every program).
    pub fn preselect(&self) -> bool {
        self.is_function_key() && self.key != "close"
    }
}

/// X keysym names with an OFM equivalent (compared ignoring ASCII case).
const KEYSYMS: &[(&str, Key)] = &[
    ("Up", Key::Up),
    ("Down", Key::Down),
    ("Left", Key::Left),
    ("Right", Key::Right),
    ("Page_Up", Key::PageUp),
    ("Prior", Key::PageUp),
    ("Page_Down", Key::PageDown),
    ("Next", Key::PageDown),
    ("Home", Key::Home),
    ("End", Key::End),
    ("Return", Key::Enter),
    ("KP_Enter", Key::Enter),
    ("Escape", Key::Escape),
    ("Tab", Key::Tab),
    ("space", Key::Space),
    ("BackSpace", Key::Backspace),
    ("Delete", Key::Delete),
    ("Insert", Key::Insert),
    ("Menu", Key::Menu),
    ("KP_Add", Key::GrayPlus),
    ("KP_Subtract", Key::GrayMinus),
    ("KP_Multiply", Key::GrayStar),
    ("KP_Divide", Key::GraySlash),
    ("KP_Decimal", Key::Keypad('.')),
    ("comma", Key::Char(',')),
    ("period", Key::Char('.')),
    ("slash", Key::Char('/')),
    ("backslash", Key::Char('\\')),
    ("minus", Key::Char('-')),
    ("equal", Key::Char('=')),
    ("grave", Key::Char('`')),
    ("semicolon", Key::Char(';')),
    ("apostrophe", Key::Char('\'')),
    ("bracketleft", Key::Char('[')),
    ("bracketright", Key::Char(']')),
];

fn key_from_keysym(name: &str) -> Option<Key> {
    if let Some((_, key)) = KEYSYMS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Some(*key);
    }
    let lower = name.to_ascii_lowercase();
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        return (1..=24).contains(&n).then_some(Key::F(n));
    }
    if let Some(d) = lower.strip_prefix("kp_") {
        let mut it = d.chars();
        return match (it.next(), it.next()) {
            (Some(c), None) if c.is_ascii_digit() => Some(Key::Keypad(c)),
            _ => None,
        };
    }
    let mut it = name.chars();
    match (it.next(), it.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(Key::Char(c.to_ascii_uppercase())),
        _ => None,
    }
}

/// Parse a GTK accelerator string such as `<Alt>F2` or `<Primary><Shift>t`. `None` for the empty
/// string, `disabled`, and anything OFM has no chord for (media keys, unknown modifiers): such
/// accelerators can never take a key from OFM.
pub fn parse_accelerator(text: &str) -> Option<KeyChord> {
    let mut mods = Mods::default();
    let mut rest = text;
    while let Some(after) = rest.strip_prefix('<') {
        let (name, tail) = after.split_once('>')?;
        match name.to_ascii_lowercase().as_str() {
            "alt" | "mod1" => mods.alt = true,
            "control" | "ctrl" | "ctl" | "primary" => mods.ctrl = true,
            "shift" | "shft" => mods.shift = true,
            "super" | "mod4" => mods.super_ = true,
            _ => return None,
        }
        rest = tail;
    }
    if rest.eq_ignore_ascii_case("ISO_Left_Tab") {
        mods.shift = true;
        return Some(KeyChord {
            key: Key::Tab,
            mods,
        });
    }
    Some(KeyChord {
        key: key_from_keysym(rest)?,
        mods,
    })
}

/// Every chord that is both a desktop accelerator and bound in OFM: one entry per setting and
/// chord, function keys first, then by chord and setting.
pub fn find_conflicts(
    system: &[SystemBinding],
    bound: &[(KeyChord, CommandId)],
) -> Vec<ShortcutConflict> {
    let mut out: Vec<ShortcutConflict> = Vec::new();
    for setting in system {
        for chord in setting
            .accelerators
            .iter()
            .filter_map(|a| parse_accelerator(a))
        {
            if out
                .iter()
                .any(|c| c.chord == chord && c.schema == setting.schema && c.key == setting.key)
            {
                continue;
            }
            let mut commands: Vec<CommandId> = Vec::new();
            for (_, id) in bound.iter().filter(|(c, _)| *c == chord) {
                if !commands.contains(id) {
                    commands.push(*id);
                }
            }
            if !commands.is_empty() {
                out.push(ShortcutConflict {
                    schema: setting.schema.clone(),
                    key: setting.key.clone(),
                    chord,
                    commands,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        (!a.is_function_key(), a.chord, &a.schema, &a.key).cmp(&(
            !b.is_function_key(),
            b.chord,
            &b.schema,
            &b.key,
        ))
    });
    out
}

/// `accelerators` without those that mean one of `chords`; all others stay, in order.
pub fn without_chords(accelerators: &[String], chords: &[KeyChord]) -> Vec<String> {
    accelerators
        .iter()
        .filter(|a| parse_accelerator(a).is_none_or(|c| !chords.contains(&c)))
        .cloned()
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::cmd;

    fn chord(s: &str) -> KeyChord {
        s.parse().unwrap()
    }

    fn strings(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_gtk_accelerators() {
        for (accel, want) in [
            ("<Alt>F2", "Alt+F2"),
            ("<alt>f10", "Alt+F10"),
            ("<Control><Alt>t", "Ctrl+Alt+T"),
            ("<Primary><Alt>T", "Ctrl+Alt+T"),
            ("<Ctrl><Shift>Escape", "Ctrl+Shift+Esc"),
            ("<Super><Shift>Page_Up", "Shift+Super+PgUp"),
            ("<Alt>space", "Alt+Space"),
            ("<Shift>ISO_Left_Tab", "Shift+Tab"),
            ("<Super>KP_5", "Super+KP5"),
            ("<Alt>grave", "Alt+`"),
            ("F12", "F12"),
        ] {
            assert_eq!(parse_accelerator(accel), Some(chord(want)), "{accel}");
        }
    }

    #[test]
    fn ignores_what_it_cannot_parse() {
        for bad in [
            "",
            "disabled",
            "<Alt>",
            "<Alt",
            "<Hyper>F2",
            "<Release>F2",
            "<Alt>Above_Tab",
            "XF86AudioPlay",
            "<Super>Super_L",
            "F25",
            "<Alt>+",
        ] {
            assert_eq!(parse_accelerator(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn conflicts_and_removal() {
        let setting = |key: &str, accels: &[&str]| SystemBinding {
            schema: "s".into(),
            key: key.into(),
            accelerators: strings(accels),
        };
        let system = vec![
            setting("terminal", &["<Primary><Alt>t"]),
            setting("run", &["<Super>r", "<Alt>F2", "<alt>f2", "junk"]),
            setting("unrelated", &["<Super>a"]),
        ];
        let bound = [
            (chord("Ctrl+Alt+T"), cmd::APP_THEME_NEXT),
            (chord("Alt+F2"), cmd::PANEL_DRIVE_MENU_RIGHT),
            (chord("Alt+F2"), cmd::PANEL_DRIVE_MENU_RIGHT),
        ];
        let found = find_conflicts(&system, &bound);
        let keys: Vec<&str> = found.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["run", "terminal"], "function keys come first");
        assert!(found[0].is_function_key() && !found[1].is_function_key());
        assert!(found[0].preselect() && !found[1].preselect());
        let close = ShortcutConflict {
            key: "close".into(),
            ..found[0].clone()
        };
        assert!(!close.preselect(), "never offer closing windows ticked");
        assert_eq!(found[0].commands, [cmd::PANEL_DRIVE_MENU_RIGHT]);
        assert_eq!(
            without_chords(&system[1].accelerators, &[chord("Alt+F2")]),
            strings(&["<Super>r", "junk"])
        );
    }
}
