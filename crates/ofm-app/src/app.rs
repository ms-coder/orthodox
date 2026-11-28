//! Application bootstrap: `adw::Application`, config/keymap/theme loading, context assembly.
//! Frozen core (T2.0); T2.2 adds session save/restore through the hooks, not here.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use ofm_config::{Config, ConfigPaths, Keymap, Theme};
use ofm_core::Location;

use crate::context::{AppContext, AppInit, Services};
use crate::dispatch::{CommandDispatcher, CommandRegistry};
use crate::navigation::goto;
use crate::theme::ThemeHost;
use crate::window::MainWindow;

/// Context and main window, kept alive together for the lifetime of the application.
type LiveApp = (Rc<AppContext>, Rc<MainWindow>);

/// Reverse-DNS application id (matches the desktop file in M10).
pub const APP_ID: &str = "io.github.mscoder.Ofm";

/// Parse `ofm [LEFT_DIR [RIGHT_DIR]]`; relative paths are made absolute against `cwd`.
/// Missing arguments default to `cwd` (left) and `$HOME` (right), falling back to `/`.
pub fn initial_locations(
    args: &[OsString],
    cwd: Option<PathBuf>,
    home: Option<PathBuf>,
) -> (Location, Location) {
    let root = PathBuf::from("/");
    let base = cwd.unwrap_or_else(|| root.clone());
    let abs = |p: &OsString| absolute(&base, p);
    let left = args.first().map(abs).unwrap_or_else(|| base.clone());
    let right = args
        .get(1)
        .map(abs)
        .or(home)
        .unwrap_or_else(|| root.clone());
    (Location::Local(left), Location::Local(right))
}

/// `arg` made absolute against `base`, without touching the file system. `.` and doubled
/// slashes go; `..` stays, because only the file system knows where `link/..` leads.
fn absolute(base: &Path, arg: &OsStr) -> PathBuf {
    // `join` with an absolute path is that path.
    base.join(arg).components().collect()
}

/// The directories another launch asks for: its raw arguments (without argv[0]) against its
/// own working directory. Not `GFile` (the `open` signal): it collapses `..` lexically.
pub fn forwarded_dirs(args: &[OsString], cwd: Option<&Path>) -> Vec<PathBuf> {
    let base = cwd.unwrap_or_else(|| Path::new("/"));
    args.iter().map(|a| absolute(base, a)).collect()
}

/// Another `ofm DIR1 [DIR2]` was started: show the first directory in the active panel and the
/// second in the other one. A locked tab stays; its directory opens in a new tab.
pub fn open_directories(ctx: &Rc<AppContext>, dirs: &[PathBuf]) {
    let other = ctx.other_side();
    for (dir, side) in dirs.iter().zip([1 - other, other]) {
        let panel = ctx.host(side).active();
        goto::navigate(ctx, &panel, Location::Local(dir.clone()), None);
    }
}

/// Load config, keymap and theme from `init.paths` (startup exception to "no I/O on the main
/// thread": CLAUDE.md invariant 2), install all command handlers and module state. Needs
/// `gtk::init()` (the theme host creates a `CssProvider`) but no window.
pub fn build_context(init: AppInit) -> Rc<AppContext> {
    let (config, mut warnings) = Config::load(&init.paths);
    let (keymap, w) = Keymap::load(&init.paths, config.preset(), config.typing());
    warnings.extend(w);
    let (themes, w) = Theme::discover(&init.paths);
    warnings.extend(w);
    warnings.extend(crate::theme::icons::warnings(&themes));
    for w in &warnings {
        tracing::warn!(file = ?w.file, "{}", w.message);
    }
    let theme = themes
        .iter()
        .find(|t| t.id == config.theme.name)
        .cloned()
        .or_else(|| Theme::builtin("far-blue"))
        .unwrap_or_default();
    let theme_host = ThemeHost::new(theme);

    let ctx = AppContext::new(
        Services::new(),
        init.paths,
        config,
        keymap,
        theme_host,
        init.left,
        init.right,
    );
    let mut registry = CommandRegistry::new();
    crate::hooks::install_commands(&mut registry);
    if !registry.duplicates().is_empty() {
        tracing::error!(commands = ?registry.duplicates(), "commands registered by more than one module");
    }
    ctx.set_dispatcher(CommandDispatcher::new(registry));
    crate::hooks::install_state(&ctx);
    // Config problems must reach the user, not only the log: they are listed in the Preferences
    // and Help dialogs, and the status line shows a hint once the window exists
    // (`notice::show_pending` in `chrome::install_ui`).
    let n = warnings.len();
    crate::dialogs::preferences::record(&ctx, warnings);
    if n > 0 {
        crate::chrome::notice::show(&ctx, &crate::dialogs::preferences::problems_hint(n));
    }
    ctx
}

/// Entry point of the binary: parse arguments, run the GTK application.
pub fn run() -> anyhow::Result<ExitCode> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Startup only: getcwd/env lookups, not file I/O.
    let cwd = std::env::current_dir().ok();
    let (left, right) = initial_locations(
        &args,
        cwd.clone(),
        std::env::var_os("HOME").map(PathBuf::from),
    );

    // Single instance: a second launch hands its arguments, byte for byte, and its working
    // directory to the running one (`command-line`).
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    // The UI closures hold only `Weak<AppContext>`, so this state is the context's owner: it must
    // live as long as the application (dropping it would kill every command and key binding).
    let state: Rc<RefCell<Option<LiveApp>>> = Rc::default();
    // Private temp directories of F3 on archive entries do not outlive the application.
    let exit_state = Rc::clone(&state);
    app.connect_shutdown(move |_| {
        if let Some((ctx, _)) = exit_state.borrow().as_ref() {
            ctx.services.archives.cleanup_all();
        }
    });
    // Create the main window from this process's own arguments.
    let start = {
        let state = Rc::clone(&state);
        Rc::new(move |app: &adw::Application| {
            let ctx = build_context(AppInit {
                paths: ConfigPaths::from_env(),
                left: left.clone(),
                right: right.clone(),
            });
            ctx.theme.apply_css();
            let win = MainWindow::new(app, &ctx);
            ctx.start_loading();
            win.present();
            // Once, on GNOME: offer to free the keys the desktop takes from OFM.
            let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
            crate::dialogs::system_keys::ask_on_first_start(&ctx, desktop.as_deref());
            *state.borrow_mut() = Some((ctx, win));
        })
    };
    // The running window, cloned out so that no borrow is held while commands run.
    let live = move || {
        state
            .borrow()
            .as_ref()
            .map(|(ctx, win)| (Rc::clone(ctx), Rc::clone(win)))
    };
    {
        let (start, live) = (Rc::clone(&start), live.clone());
        app.connect_activate(move |app| match live() {
            Some((_, win)) => win.present(),
            None => start(app),
        });
    }
    app.connect_command_line(move |app, command_line| {
        match live() {
            Some((ctx, win)) => {
                let args = command_line.arguments();
                let args = args.get(1..).unwrap_or_default();
                open_directories(&ctx, &forwarded_dirs(args, command_line.cwd().as_deref()));
                win.present();
            }
            // The first instance: its arguments are already in `left` / `right`.
            None => start(app),
        }
        glib::ExitCode::SUCCESS
    });
    let argv: Vec<OsString> = std::env::args_os().collect();
    let code = app.run_with_args_os(&argv);
    Ok(code.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn initial_locations_rules() {
        let cwd = Some(PathBuf::from("/work"));
        let home = Some(PathBuf::from("/home/u"));
        let (l, r) = initial_locations(&[], cwd.clone(), home.clone());
        assert_eq!(l, Location::Local("/work".into()));
        assert_eq!(r, Location::Local("/home/u".into()));
        let (l, r) = initial_locations(&[os("a"), os("/b")], cwd.clone(), home);
        assert_eq!(l, Location::Local("/work/a".into()));
        assert_eq!(r, Location::Local("/b".into()));
        let (l, r) = initial_locations(&[], None, None);
        assert_eq!(l, Location::Local("/".into()));
        assert_eq!(r, Location::Local("/".into()));
    }

    #[test]
    fn forwarded_arguments_keep_bytes_dotdot_and_the_callers_directory() {
        use std::os::unix::ffi::OsStringExt;
        let odd = OsString::from_vec(b"odd-\xff name".to_vec());
        let dirs = forwarded_dirs(
            &[odd, os("/abs/"), os("link/.."), os("."), os("../up")],
            Some(Path::new("/work/sub")),
        );
        let bytes: Vec<&[u8]> = dirs
            .iter()
            .map(|d| d.as_os_str().as_encoded_bytes())
            .collect();
        assert_eq!(
            bytes,
            [
                &b"/work/sub/odd-\xff name"[..],
                b"/abs",
                b"/work/sub/link/..",
                b"/work/sub",
                b"/work/sub/../up",
            ]
        );
        // The first launch resolves its arguments the same way.
        let (l, _) = initial_locations(&[os("link/..")], Some("/work".into()), None);
        assert_eq!(l, Location::Local("/work/link/..".into()));
    }
}
