//! `ThemeHost`: current theme + palette + CSS provider; instant switching.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk;
use ofm_config::Theme;
use ofm_config::theme::Base;

use super::{Palette, SystemColors, css, mix};
use crate::signal::Signal;

/// Runtime theme state (`AppContext::theme`).
pub struct ThemeHost {
    /// The theme the user chose; what is drawn may differ (high contrast).
    chosen: RefCell<Rc<Theme>>,
    /// GNOME's high-contrast preference.
    high_contrast: Cell<bool>,
    palette: RefCell<Rc<Palette>>,
    system: RefCell<SystemColors>,
    provider: gtk::CssProvider,
    attached: RefCell<bool>,
    /// Emitted after every theme switch with the new palette; custom widgets redraw.
    pub changed: Signal<Rc<Palette>>,
}

impl ThemeHost {
    /// Host showing `theme`. Does not touch the display until [`apply_css`](Self::apply_css).
    pub fn new(theme: Theme) -> Rc<Self> {
        let system = SystemColors::fallback();
        let theme = Rc::new(theme);
        let palette = Rc::new(Palette::from_theme(Rc::clone(&theme), system));
        Rc::new(ThemeHost {
            chosen: RefCell::new(theme),
            high_contrast: Cell::new(false),
            palette: RefCell::new(palette),
            system: RefCell::new(system),
            provider: gtk::CssProvider::new(),
            attached: RefCell::new(false),
            changed: Signal::new(),
        })
    }

    /// Current palette.
    pub fn palette(&self) -> Rc<Palette> {
        Rc::clone(&self.palette.borrow())
    }

    /// The chosen theme (its id is what theme switching and the config use).
    pub fn theme(&self) -> Rc<Theme> {
        Rc::clone(&self.chosen.borrow())
    }

    /// The system colours last set.
    pub fn system_colors(&self) -> SystemColors {
        *self.system.borrow()
    }

    /// Update the system colours behind `@role` references (T2.2: from `adw::StyleManager`) and
    /// rebuild the palette.
    pub fn set_system_colors(&self, system: SystemColors) {
        *self.system.borrow_mut() = system;
        self.rebuild();
    }

    /// Follow GNOME's high-contrast preference: while on, themes with fixed colours are drawn
    /// with the system colours of the Adwaita theme (ADR-0005). The choice itself is kept.
    pub fn set_high_contrast(&self, on: bool) {
        if self.high_contrast.replace(on) != on {
            self.rebuild();
        }
    }

    /// Switch theme: rebuild palette, regenerate CSS, notify widgets.
    pub fn set_theme(&self, theme: Theme) {
        *self.chosen.borrow_mut() = Rc::new(theme);
        self.rebuild();
    }

    fn rebuild(&self) {
        let high_contrast = self.high_contrast.get();
        let theme = drawn_theme(&self.theme(), high_contrast);
        let mut system = self.system_colors();
        if high_contrast {
            // "Dim" text (hidden files) must stay readable.
            system.dim = mix(system.view_fg, system.view_bg, 0.8);
        }
        let palette = Rc::new(Palette::from_theme(theme, system));
        *self.palette.borrow_mut() = Rc::clone(&palette);
        self.apply_css();
        // May re-enter through a StyleManager notification, which rebuilds again: emit
        // whatever is current afterwards.
        self.apply_color_scheme(&palette);
        self.changed.emit(&self.palette());
    }

    /// Make standard widgets (dialogs, scrollbars, popovers) light or dark to match the theme:
    /// fixed themes force the scheme by the panel background, `base = "adwaita"` themes follow the
    /// GNOME preference. A no-op without a display.
    fn apply_color_scheme(&self, palette: &Palette) {
        if gdk::Display::default().is_none() {
            return;
        }
        let scheme = if palette.theme.base == Base::Adwaita {
            adw::ColorScheme::Default
        } else if css::is_dark(palette) {
            adw::ColorScheme::ForceDark
        } else {
            adw::ColorScheme::ForceLight
        };
        let sm = adw::StyleManager::default();
        if sm.color_scheme() != scheme {
            sm.set_color_scheme(scheme);
        }
    }

    /// Regenerate the CSS and (first time) attach the provider to the default display; a no-op
    /// without a display.
    pub fn apply_css(&self) {
        let text = css::generate(&self.palette());
        self.provider.load_from_string(&text);
        if !*self.attached.borrow()
            && let Some(display) = gdk::Display::default()
        {
            gtk::style_context_add_provider_for_display(
                &display,
                &self.provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            *self.attached.borrow_mut() = true;
        }
    }
}

/// What is actually drawn for `chosen`: under high contrast a fixed theme gives way to the
/// built-in Adwaita theme, keeping its font.
fn drawn_theme(chosen: &Rc<Theme>, high_contrast: bool) -> Rc<Theme> {
    if high_contrast
        && chosen.base == Base::Fixed
        && let Some(mut theme) = Theme::builtin("adwaita")
    {
        theme.font = chosen.font.clone();
        return Rc::new(theme);
    }
    Rc::clone(chosen)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn high_contrast_replaces_fixed_themes_only() {
        for id in ["far-blue", "commander-light"] {
            let chosen = Rc::new(Theme::builtin(id).expect("builtin"));
            let drawn = drawn_theme(&chosen, true);
            assert_eq!(drawn.base, Base::Adwaita, "{id}");
            assert_eq!(drawn.font, chosen.font, "{id}");
            assert_eq!(drawn_theme(&chosen, false), chosen);
        }
        let adwaita = Rc::new(Theme::builtin("adwaita").expect("builtin"));
        assert_eq!(drawn_theme(&adwaita, true), adwaita);
    }
}
