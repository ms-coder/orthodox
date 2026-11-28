//! The F-key bar (F32): ten clickable cells showing the command bound to F1..F10 in the current
//! keymap. Holding Shift/Ctrl/Alt switches the labels to the modified bindings (`Shift+F5` ...).
//!
//! Modifier state: GDK reports the state BEFORE a key event (and so does the `modifiers` signal),
//! so the labels are derived from the modifier key values of press and release ([`ModTracker`]),
//! reset whenever focus or activation changes (dialogs, popovers, other windows may swallow a
//! release) and re-read from the pointer when it moves over the bar. A click never uses what the
//! bar shows: it resolves the command from the modifier state of the click event itself, so a
//! stale label (e.g. a release the compositor kept) cannot run another, destructive command.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use ofm_core::{CommandId, Key, KeyChord, Mods};

use super::labels::{command_title, short_label};
use crate::context::AppContext;
use crate::i18n::tr;

const KEYS: u8 = 10;

struct FCell {
    button: gtk::Button,
    label: gtk::Label,
}

/// One of the modifiers that have F-key variants (Super and AltGr have none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModKind {
    Shift,
    Ctrl,
    Alt,
}

impl ModKind {
    fn of(key: gdk::Key) -> Option<ModKind> {
        match key {
            gdk::Key::Shift_L | gdk::Key::Shift_R => Some(ModKind::Shift),
            gdk::Key::Control_L | gdk::Key::Control_R => Some(ModKind::Ctrl),
            // Alt pressed after Shift reports Meta on common layouts.
            gdk::Key::Alt_L | gdk::Key::Alt_R | gdk::Key::Meta_L | gdk::Key::Meta_R => {
                Some(ModKind::Alt)
            }
            _ => None,
        }
    }

    fn field(self, mods: &mut Mods) -> &mut bool {
        match self {
            ModKind::Shift => &mut mods.shift,
            ModKind::Ctrl => &mut mods.ctrl,
            ModKind::Alt => &mut mods.alt,
        }
    }
}

/// The modifier keys seen going down (by hardware key code, so left and right count separately).
#[derive(Debug, Default)]
pub struct ModTracker {
    down: Vec<(u32, ModKind)>,
}

impl ModTracker {
    /// Modifiers held AFTER a key event. `state` is what GDK reports: the state before it.
    pub fn after(
        &mut self,
        key: gdk::Key,
        keycode: u32,
        state: gdk::ModifierType,
        pressed: bool,
    ) -> Mods {
        let mut mods = mods_from_state(state);
        // A release we never got: nothing of that kind was held before this event.
        self.down.retain(|&(_, k)| *k.field(&mut mods));
        let kind = ModKind::of(key).or_else(|| {
            self.down
                .iter()
                .find(|&&(c, _)| c == keycode && !pressed)
                .map(|&(_, k)| k)
        });
        if let Some(kind) = kind {
            self.down.retain(|&(c, _)| c != keycode);
            if pressed {
                self.down.push((keycode, kind));
            }
            *kind.field(&mut mods) = self.down.iter().any(|&(_, k)| k == kind);
        }
        mods
    }

    /// Forget every key (focus left; releases may never arrive).
    pub fn clear(&mut self) {
        self.down.clear();
    }
}

/// The bar widget and its state.
pub struct FKeyBar {
    /// Root widget (goes into `MainWindow::fkeybar_slot`).
    pub root: gtk::Box,
    cells: Vec<FCell>,
    mods: Cell<Mods>,
    tracker: RefCell<ModTracker>,
    /// Modifier state of the button/touch release being dispatched right now.
    click_mods: Cell<Option<Mods>>,
    /// Command the last click ran (tests).
    last_click: Cell<Option<CommandId>>,
    ctx: Weak<AppContext>,
}

/// Command bound to `F<n>` with `mods` in the main window's keymap (no command-line text).
pub fn command_for(ctx: &AppContext, n: u8, mods: Mods) -> Option<CommandId> {
    let chord = KeyChord {
        key: Key::F(n),
        mods,
    };
    ctx.keymap.borrow().resolve_main(chord, false)
}

/// Modifier set from a GDK state (Shift, Ctrl, Alt only: Super is not part of F-key variants).
pub fn mods_from_state(state: gdk::ModifierType) -> Mods {
    Mods {
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
        super_: false,
    }
}

impl FKeyBar {
    /// Build the bar for `ctx` (labels for no modifiers).
    pub fn new(ctx: &Rc<AppContext>) -> Rc<FKeyBar> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_homogeneous(true);
        root.add_css_class("ofm-fkeybar");
        let mut cells = Vec::new();
        for n in 1..=KEYS {
            let num = gtk::Label::new(Some(&n.to_string()));
            num.add_css_class("ofm-fkey-num");
            let label = gtk::Label::new(None);
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.add_css_class("ofm-fkey-label");
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            content.append(&num);
            content.append(&label);
            let button = gtk::Button::new();
            button.set_child(Some(&content));
            button.set_has_frame(false);
            button.set_focusable(false);
            button.set_focus_on_click(false);
            button.add_css_class("ofm-fkey");
            root.append(&button);
            cells.push(FCell { button, label });
        }
        let bar = Rc::new(FKeyBar {
            root,
            cells,
            mods: Cell::new(Mods::default()),
            tracker: RefCell::default(),
            click_mods: Cell::new(None),
            last_click: Cell::new(None),
            ctx: Rc::downgrade(ctx),
        });
        for (n, cell) in (1..=KEYS).zip(&bar.cells) {
            let weak = Rc::downgrade(&bar);
            cell.button.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.run_click(n);
                }
            });
        }
        follow_pointer(&bar);
        bar.refresh();
        bar
    }

    /// Run F`n` with the modifiers of the click event (none for a click without one, e.g. from
    /// assistive technology). Never what the labels show.
    fn run_click(&self, n: u8) {
        let mods = self.click_mods.take().unwrap_or_default();
        self.set_mods(mods);
        let Some(ctx) = self.ctx.upgrade() else {
            return;
        };
        let cmd = command_for(&ctx, n, mods).filter(|c| ctx.command_available(*c));
        self.last_click.set(cmd);
        if let Some(cmd) = cmd {
            ctx.execute(cmd);
        }
    }

    /// A key went down or up in the window.
    fn key_event(&self, key: gdk::Key, keycode: u32, state: gdk::ModifierType, pressed: bool) {
        let mods = self
            .tracker
            .borrow_mut()
            .after(key, keycode, state, pressed);
        self.set_mods(mods);
    }

    /// Show the unmodified labels and forget the held keys.
    pub fn reset_mods(&self) {
        self.tracker.borrow_mut().clear();
        self.set_mods(Mods::default());
    }

    /// Show the variants for `mods` (called when the held modifiers change).
    pub fn set_mods(&self, mods: Mods) {
        if self.mods.replace(mods) != mods {
            self.refresh();
        }
    }

    /// Currently shown modifier set.
    pub fn mods(&self) -> Mods {
        self.mods.get()
    }

    /// Re-read the keymap (after `app.reload_config`) and update every cell.
    pub fn refresh(&self) {
        let Some(ctx) = self.ctx.upgrade() else {
            return;
        };
        let mods = self.mods.get();
        for (i, cell) in self.cells.iter().enumerate() {
            let n = u8::try_from(i + 1).unwrap_or(1);
            let cmd = command_for(&ctx, n, mods);
            let text = cmd.map(short_label).unwrap_or_default();
            cell.label.set_text(&text);
            // A key without a command, or a command without a handler (not implemented yet),
            // shows an empty, insensitive cell instead of silently doing nothing.
            let available = cmd.is_some_and(|c| ctx.command_available(c));
            cell.button.set_sensitive(available);
            if cmd.is_some() {
                cell.button.remove_css_class("empty");
            } else {
                cell.button.add_css_class("empty");
            }
            let name = match cmd {
                Some(c) => format!("F{n}: {}", tr(command_title(&ctx, c))),
                None => format!("F{n}"),
            };
            cell.button
                .update_property(&[gtk::accessible::Property::Label(&name)]);
        }
    }

    /// Whether cell `n` (1..=10) takes clicks: it shows a command that has a handler (tests).
    pub fn is_enabled(&self, n: usize) -> bool {
        n.checked_sub(1)
            .and_then(|i| self.cells.get(i))
            .is_some_and(|c| c.button.is_sensitive())
    }

    /// Texts of the ten labels (tests).
    pub fn labels(&self) -> Vec<String> {
        self.cells
            .iter()
            .map(|c| c.label.text().to_string())
            .collect()
    }

    /// The command the last click ran (tests).
    pub fn last_click(&self) -> Option<CommandId> {
        self.last_click.get()
    }

    /// The button of cell `n` (1..=10) (tests: real pointer clicks).
    pub fn button(&self, n: usize) -> Option<gtk::Button> {
        n.checked_sub(1)
            .and_then(|i| self.cells.get(i))
            .map(|c| c.button.clone())
    }

    /// Click cell `n` (1..=10) without a pointer event: the unmodified command (tests).
    pub fn click(&self, n: usize) {
        if let Some(c) = n.checked_sub(1).and_then(|i| self.cells.get(i)) {
            c.button.emit_clicked();
        }
    }
}

/// Keep the labels in step with the pointer: a pointer event carries the current modifier state,
/// which repairs a stale label before it can be clicked and is what a click runs with.
fn follow_pointer(bar: &Rc<FKeyBar>) {
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(bar);
    motion.connect_motion(move |c, _, _| {
        if let Some(bar) = weak.upgrade() {
            bar.set_mods(mods_from_state(c.current_event_state()));
        }
    });
    bar.root.add_controller(motion);

    // Capture phase on the bar: runs before the button's own gesture emits `clicked`.
    let raw = gtk::EventControllerLegacy::new();
    raw.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(bar);
    raw.connect_event(move |_, event| {
        let kind = event.event_type();
        let released = matches!(
            kind,
            gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd
        );
        let pressed = matches!(
            kind,
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin
        );
        if (pressed || released)
            && let Some(bar) = weak.upgrade()
        {
            let mods = mods_from_state(event.modifier_state());
            bar.set_mods(mods);
            if released {
                bar.click_mods.set(Some(mods));
                // Only for the `clicked` of this very event.
                let weak = Rc::downgrade(&bar);
                glib::idle_add_local_once(move || {
                    if let Some(bar) = weak.upgrade() {
                        bar.click_mods.set(None);
                    }
                });
            }
        }
        glib::Propagation::Proceed
    });
    bar.root.add_controller(raw);
}

/// Track the held modifiers on `window` (capture phase, never consumes keys) and reset them when
/// the activation or the focused widget changes (another window, a dialog or a popover opening or
/// closing), because the release may then be delivered elsewhere or nowhere.
pub fn follow_modifiers(window: &impl IsA<gtk::Window>, bar: &Rc<FKeyBar>) {
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(bar);
    controller.connect_key_pressed(move |_, key, keycode, state| {
        if let Some(bar) = weak.upgrade() {
            bar.key_event(key, keycode, state, true);
        }
        glib::Propagation::Proceed
    });
    let weak = Rc::downgrade(bar);
    controller.connect_key_released(move |_, key, keycode, state| {
        if let Some(bar) = weak.upgrade() {
            bar.key_event(key, keycode, state, false);
        }
    });
    window.as_ref().add_controller(controller);
    let weak = Rc::downgrade(bar);
    window.as_ref().connect_is_active_notify(move |_| {
        if let Some(bar) = weak.upgrade() {
            bar.reset_mods();
        }
    });
    let weak = Rc::downgrade(bar);
    window.as_ref().connect_focus_widget_notify(move |_| {
        if let Some(bar) = weak.upgrade() {
            bar.reset_mods();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_mapping() {
        let m = mods_from_state(gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::ALT_MASK);
        assert!(m.shift && m.alt && !m.ctrl && !m.super_);
        assert_eq!(mods_from_state(gdk::ModifierType::empty()), Mods::default());
        // Caps lock / num lock never count.
        assert_eq!(
            mods_from_state(gdk::ModifierType::LOCK_MASK),
            Mods::default()
        );
    }

    #[test]
    fn tracker_follows_press_and_release_not_the_stale_state() {
        let shift = gdk::ModifierType::SHIFT_MASK;
        let none = gdk::ModifierType::empty();
        let mut t = ModTracker::default();
        // GDK's state is the one before the event.
        assert!(t.after(gdk::Key::Shift_L, 50, none, true).shift);
        assert!(t.after(gdk::Key::Shift_R, 62, shift, true).shift);
        assert!(t.after(gdk::Key::Shift_L, 50, shift, false).shift);
        assert!(!t.after(gdk::Key::Shift_R, 62, shift, false).shift);
        // Pressed elsewhere, released here.
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        assert!(!t.after(gdk::Key::Control_L, 37, ctrl, false).ctrl);
        // A lost release is forgotten once the state says nothing was held.
        assert!(t.after(gdk::Key::Shift_L, 50, none, true).shift);
        assert!(t.after(gdk::Key::Shift_R, 62, none, true).shift);
        assert!(!t.after(gdk::Key::Shift_R, 62, shift, false).shift);
        // Alt pressed with Shift held is Meta; released it still ends Alt.
        assert!(t.after(gdk::Key::Meta_L, 64, shift, true).alt);
        let both = shift | gdk::ModifierType::ALT_MASK;
        assert!(!t.after(gdk::Key::Alt_L, 64, both, false).alt);
        // Other keys leave the state as reported.
        assert!(t.after(gdk::Key::a, 38, ctrl, true).ctrl);
    }
}
