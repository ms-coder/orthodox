//! Window chrome: F-key bar, F9 menu bar, status line texts, `app.*` commands. Owner: T2.2
//! (everything under `chrome/`).
//!
//! Widgets go into the slots of `MainWindow` (`menubar_slot`, `fkeybar_slot`, `cmdline_slot`; the
//! per-panel status line lives in `window/panel_view.rs` and formats through [`statusline`]);
//! they are built from the command registry (`ofm_core::commands::ALL`) and the keymap, and run
//! commands via `ctx.execute(cmd)` only.

pub mod contextmenu;
pub mod fkeybar;
pub(crate) mod labels;
pub mod menubar;
pub mod menus;
pub mod notice;
pub mod statusline;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use ofm_config::{Config, Keymap, Theme};
use ofm_core::cmd;

use crate::context::AppContext;
use crate::dispatch::CommandRegistry;
use crate::signal::Signal;
use crate::theme::{self, ThemeState};
use crate::widgets::file_list;
use crate::window::MainWindow;
use crate::wiring;

pub use fkeybar::FKeyBar;
pub use menubar::MenuBar;

/// Chrome state in `ctx.ext`.
#[derive(Default)]
pub struct ChromeState {
    /// The F-key bar once the window is built.
    pub fkeybar: RefCell<Option<Rc<FKeyBar>>>,
    /// The menu bar once the window is built.
    pub menubar: RefCell<Option<Rc<MenuBar>>>,
    /// Emitted after the keymap was replaced (`app.reload_config`).
    pub keymap_changed: Signal<()>,
}

/// Register `app.menu`, `app.theme_next`, `app.reload_config`, `app.help`, `app.preferences` and
/// the panel context menu. (`app.quit` and the window commands are in `window/commands.rs`.)
pub fn install_commands(reg: &mut CommandRegistry) {
    reg.register(cmd::APP_MENU, |ctx| {
        let bar = ctx
            .ext
            .get::<ChromeState>()
            .and_then(|s| s.menubar.borrow().clone());
        if let Some(bar) = bar {
            bar.toggle();
        }
    });
    reg.register(cmd::APP_THEME_NEXT, |ctx| {
        let Some(state) = ctx.ext.get::<ThemeState>() else {
            return;
        };
        let current = ctx.theme.theme();
        if let Some(next) = state.next_after(&current.id) {
            theme::registry::switch_to(ctx, &next.id);
        }
    });
    reg.register(cmd::APP_RELOAD_CONFIG, reload_config);
    reg.register(cmd::APP_HELP, |ctx| {
        crate::dialogs::help::present(ctx);
    });
    reg.register(cmd::APP_PREFERENCES, |ctx| {
        crate::dialogs::preferences::present(ctx);
    });
    contextmenu::install_commands(reg);
}

/// Create chrome state in `ctx.ext`.
pub fn install_state(ctx: &Rc<AppContext>) {
    ctx.ext.insert(Rc::new(ChromeState::default()));
    notice::install_state(ctx);
    contextmenu::install_state(ctx);
}

/// Show the unmodified F-key labels again: for when the window stops seeing key releases.
pub fn reset_fkey_modifiers(ctx: &AppContext) {
    let bar = ctx
        .ext
        .get::<ChromeState>()
        .and_then(|s| s.fkeybar.borrow().clone());
    if let Some(bar) = bar {
        bar.reset_mods();
    }
}

/// Build F-key bar / menu bar into the window slots.
pub fn install_ui(ctx: &Rc<AppContext>, win: &MainWindow) {
    let Some(state) = ctx.ext.get::<ChromeState>() else {
        return;
    };
    let menubar = MenuBar::new(ctx);
    win.menubar_slot.append(&menubar.root);
    let fkeys = FKeyBar::new(ctx);
    win.fkeybar_slot.append(&fkeys.root);
    fkeybar::follow_modifiers(&win.window, &fkeys);
    win.cmdline_slot.add_css_class("ofm-cmdline");
    {
        let fkeys = Rc::clone(&fkeys);
        state.keymap_changed.connect(move |()| fkeys.refresh());
    }
    *state.menubar.borrow_mut() = Some(menubar);
    *state.fkeybar.borrow_mut() = Some(fkeys);
    // The config-problems hint stored before the window existed (see `app::build_context`).
    notice::show_pending(ctx, win);
}

/// Everything `app.reload_config` loads on the worker.
struct Reloaded {
    config: Config,
    keymap: Keymap,
    themes: Vec<Theme>,
    warnings: Vec<ofm_config::Warning>,
}

/// `app.reload_config`: re-read config, keymap and themes on a worker, then swap them in.
fn reload_config(ctx: &Rc<AppContext>) {
    let paths = ctx.paths.clone();
    let rx = wiring::run_on_pool(&ctx.services.pool, move |tx| {
        let (config, mut warnings) = Config::load(&paths);
        let (keymap, w) = Keymap::load(&paths, config.preset(), config.typing());
        warnings.extend(w);
        let (themes, w) = Theme::discover(&paths);
        warnings.extend(w);
        let _ = tx.send_blocking(Reloaded {
            config,
            keymap,
            themes,
            warnings,
        });
    });
    let weak = Rc::downgrade(ctx);
    wiring::attach(
        rx,
        move |r| {
            if let Some(ctx) = weak.upgrade() {
                apply_reloaded(&ctx, r);
            }
            std::ops::ControlFlow::Break(())
        },
        || {},
    );
}

fn apply_reloaded(ctx: &Rc<AppContext>, mut r: Reloaded) {
    // Icon names can only be checked against the icon theme here, on the GTK thread.
    r.warnings.extend(theme::icons::warnings(&r.themes));
    for w in &r.warnings {
        tracing::warn!(file = ?w.file, "{}", w.message);
    }
    // Problems of the reload reach the user like at startup (status line + dialogs).
    let n = r.warnings.len();
    crate::dialogs::preferences::record(ctx, r.warnings);
    if n > 0 {
        notice::show(ctx, &crate::dialogs::preferences::problems_hint(n));
    }
    let theme_name = r.config.theme.name.clone();
    file_list::configure(&r.config.panels);
    *ctx.config.borrow_mut() = r.config;
    ctx.keymap.replace(Rc::new(r.keymap));
    theme::registry::apply_discovered(ctx, r.themes);
    if ctx.theme.theme().id != theme_name
        && let Some(t) = ctx
            .ext
            .get::<ThemeState>()
            .and_then(|s| s.find(&theme_name))
    {
        ctx.theme.set_theme(t);
    }
    if let Some(state) = ctx.ext.get::<ChromeState>() {
        state.keymap_changed.emit(&());
    }
    if let Some(win) = ctx.window() {
        win.left.list.queue_draw();
        win.right.list.queue_draw();
    }
    tracing::info!("configuration reloaded");
}

/// Make a menu item take the keyboard focus when the pointer moves over it, so a menu has exactly
/// one highlighted item whether it is driven by mouse or keyboard. A pointer that merely rests
/// where the menu opens does not count: only an actual movement does.
fn follow_pointer(button: &gtk::Button) {
    use gtk::prelude::*;
    let motion = gtk::EventControllerMotion::new();
    let last = std::cell::Cell::new(None::<(f64, f64)>);
    motion.connect_motion(move |controller, x, y| {
        let moved = last
            .replace(Some((x, y)))
            .is_some_and(|prev| prev != (x, y));
        if moved
            && let Some(button) = controller.widget()
            && button.is_sensitive()
            && !button.has_focus()
        {
            button.grab_focus();
        }
    });
    button.add_controller(motion);
}
