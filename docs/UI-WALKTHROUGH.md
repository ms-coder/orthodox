# UI walkthrough, 2026-11-28

Exploratory run of the real binary on Xvfb without a window manager (raw keycodes; confirm 2-4 on
real Wayland). 1 critical, 3 high, 5 medium, 7 low. "once" = seen a single time.
Screenshots were kept in the session scratchpad only.

| # | Sev | Finding | Likely code |
|---|---|---|---|
| 1 | critical | F-key bar modifier state lags one event (the "Alt stays" bug). Hold: bar stays normal; release: bar switches to the variant and stays. Tap Shift, click "8": permanent delete opens. Stuck after Ctrl+Shift+M, or Ctrl pressed elsewhere and released in OFM. Can also stick on Wayland when a release is never delivered; the click runs the cached command. | `chrome/fkeybar.rs` follow_modifiers |
| 2 | high | After focus returns to the command line (Ctrl+O twice, F7 then Esc) its text is selected: the next key replaces it. | `cmdline/ui.rs`, `navigation/modal.rs` |
| 3 | high | Panel splitter cannot be dragged (F01). Cause not proven: stored ratio reapplied on every layout. | `window/layout.rs` |
| 4 | high | About 577x400 with 10 tabs: both panels disappear. | `window/panel_view.rs` tab strip |
| 5 | medium | Holding Alt and typing two letters: quick search shows only the first. | `dispatch.rs`, `navigation/quicksearch.rs` |
| 6 | medium | Times inside archives shifted by the UTC offset (zip). | `ofm-vfs/src/archive` |
| 7 | medium | (once) Compare dialog clipped at 577x400, buttons off-window, no scrolling. | `dialogs/compare.rs` |
| 8 | medium | (once) Find window will not shrink below about 985x701. | `dialogs/find.rs` |
| 9 | medium | Adwaita is dark after live switch with Ctrl+Alt+T, light after restart. | `theme/host.rs` ~104 |
| 10 | low | Viewer "Go to": neither radio selected in text mode. | `viewer/dialogs.rs` ~195 |
| 11 | low | Viewer bottom hints look clickable but are not; "Alt+F8 Go to" truncates at 1100 px. | viewer |
| 12 | low | Find window uses orange accents and another font in Far Blue. | `dialogs/find.rs` |
| 13 | low | Mouse-opened context menu highlights first and last row (maybe X11 only). | `chrome/contextmenu.rs` |
| 14 | low | Result panels show `list:1$` as the command prompt. | `cmdline/prompt.rs` |
| 15 | low | (once) Move dialog says "a different name *copies* under that name". | `dialogs/copy.rs` |
| 16 | low | (once) Help lists raw command ids before each title. | `dialogs/help.rs` |

Not covered: real Wayland/GNOME; quit with running jobs; conflict, password and trust dialogs;
running file jobs; permissions; F4/Shift+F4/Open with; user menu execution; drag and drop,
clipboard; hotlist editing; wheel scrolling; batch-rename undo; focus after closing viewer/Find.
