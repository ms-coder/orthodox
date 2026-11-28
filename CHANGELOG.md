# Changelog

## 1.0.0-rc.1 (2026-11-28)

First release candidate. Changes since the first packaged build (0.1.0).

Performance has not been measured against the targets in the specification (startup time,
folders with 100,000 files, memory use).

### Added

- A second `ofm DIR [DIR]` opens its folders in the running window. A locked tab keeps its
  folder; the new folder opens in a tab beside it
- `Shift+Left` and `Shift+Right` extend the selection by one column
- Screen readers get names for progress bars, terminals and the spinner, and hear which file is
  under the cursor
- tar archives compressed in several streams (as `pbzip2` and `pzstd` write them) open completely

### Changed

- While GNOME's high contrast is on, Far Blue and Commander Light are drawn like Adwaita; the
  chosen theme is kept. The file lists re-measure their rows when GNOME's large text is on

### GNOME shortcuts

- On GNOME, OFM asks once whether to remove the desktop shortcuts that take keys from it, and can
  restore them (`Ctrl+Alt+K`, Options menu)
- `[general] inhibit_system_shortcuts` is now off by default, so GNOME no longer shows its
  permission question

### Fixed

- `Space` marks files only while the command line is empty and the panels are visible;
  otherwise it types a space
- In the terminal view the keys reach the shell, not the hidden panels. `Ctrl+O` gives the
  focus to the shell
- Dialogs: quitting with running jobs and deleting never put `Enter` on the destructive action;
  a dialog used with the keyboard only activates its focused button; themed dialogs dim the
  window instead of painting over it; the labels of the function key bar reset when a dialog opens
- `F4` on a file inside an archive says that the file is read-only. A dismissed archive password
  prompt is reported as "Cancelled: no password was entered", not as an error; a failed mount
  shows why
- Extracting a damaged compressed tar no longer reports success: the checksum of the compressed
  stream is verified after the last file
- A damaged bzip2 stream no longer aborts the program
- Viewer search: case-insensitive search compares characters, not encoded bytes; text that the
  file's encoding cannot represent matches nothing; searches always move on and honour cancel;
  a failed search is an error, not "Not found"
- A failed line count in the viewer is shown and logged
- A themes directory that was removed and created again is watched again
- File masks with long `[...]` classes match in time linear in the file name
- The program no longer aborts when the terminal follows the panel into a folder whose name is
  not UTF-8
- `ofm DIR` handed to a running instance keeps `..` in the path. `--help` names the project URL

- File operations in a panel opened through `..` behind a symbolic link act in the folder the
  panel shows, not in the one the spelled path suggests
- Panelizing `ls -a` or `find .` no longer lists the current folder or the one above it as a row;
  search results never list a searched folder or a folder above it
- The function key bar no longer lags behind `Shift`, `Ctrl` and `Alt`; a click uses the keys
  held at that moment
- The command line is not selected when the focus returns to it; the panel splitter can be
  dragged; many tabs no longer push the panels away; the compare and find windows fit small
  screens
- One highlighted row in menus and lists: the pointer outlines, it does not look selected
- Times of files inside zip archives are shown in local time correctly
- The theme choice is saved for any theme name

### Known limitations

See [the user guide](docs/USER-GUIDE.md#known-limitations).

## 0.1.0 (unreleased)

First packaged build.

### Features

- Two panels with tabs, locked tabs, brief, full and custom views, natural sorting, session restore
- Quick search and filter, history, hotlist, drive and mount menu
- Command line and embedded terminal with folder sync (bash, zsh, fish)
- Copy, move, rename, make folder, Trash and permanent delete, links, properties
- Background job queue with pause, resume and cancel; conflict handling
- Batch rename in an editor with preview and undo
- Viewer (text and hex, six encodings, search), quick view, external editor
- Find files (names, contents, size, date, inside archives) and result panels
- Read-only zip, tar and 7z archives, including encrypted zip and 7z
- Folder compare, user menu with per-folder menus
- Far, Total Commander and Midnight Commander key presets, all rebindable
- Far Blue, Commander Light and Adwaita themes with highlighting rules and icons
- Clipboard and drag and drop with GNOME Files
- Debian package, desktop entry, AppStream data, man page
- `ofm --version`, `--help`, `--dump-keys`

### Known limitations

See [the user guide](docs/USER-GUIDE.md#known-limitations).
