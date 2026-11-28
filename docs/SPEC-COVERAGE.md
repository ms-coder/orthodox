# OFM v1.0 spec coverage (T9.5)

Date: 2026-11-28 (first audit and T9.5: 2026-11-27). Branch `main` at 2bc2af3. Method: static reading of code, keymaps and test names, so "tested by" means the test exists (the rows changed by T9.5 were also run); visual and timing criteria (smooth scroll, 10 GB open, high contrast) were not measured. The T10.2 refresh (2026-11-28) read the code again for every row with a gap and for every limitation in the user guide; it ran nothing but `ofm --dump-keys`.

All 133 command ids in `ofm-core/src/commands.rs` have a registered handler (`every_command_has_a_handler`) and a key in each preset (`every_preset_covers_every_command_without_conflicts`). Paths are relative to `crates/`.

| ID | Status | Implemented in | Tested by | Gap |
|---|---|---|---|---|
| F01 | done | ofm-app/src/window/layout.rs | `session_survives_a_restart`, `ratio_conversions` | none found |
| F02 | done | ofm-app/src/widgets/file_list/ | `parse_modes_and_columns`, `brief_scrolls_whole_columns` | Custom columns set only through config; smoothness not measured |
| F03 | done | ofm-core/src/panel/sort.rs | `natural_order_in_view`, `sort_names_round_trip` | none found |
| F04 | done | ofm-app/src/chrome/statusline.rs | `summaries`, `cursor_text`, `spec_gap_behaviours` | none found |
| F05 | done | ofm-app/src/navigation/tabs.rs | `keys_tabs_and_view_mode`, `keys_tab_and_cursor_then_quit_saves_session` | none found |
| F06 | done | ofm-app/src/navigation/quicksearch.rs | `typing_modes`, `mask_chords_do_not_block_alt_letter_quick_search` | none found |
| F07 | done | ofm-app/src/dialogs/hotlist.rs, navigation/history.rs | `back_forward_and_truncate`, `round_trip_with_non_utf8_bookmark` | none found |
| F08 | done | ofm-app/src/navigation/mount.rs | `spec_gap_behaviours` (drive menu rows, mount failure message) | "Trash" entry is the home trash only; mounting a real device is a manual check |
| F09 | done | ofm-app/src/navigation/goto.rs | `keys_enter_dir_and_go_up`, `t23_commands_have_handlers_and_keys_in_far_and_tc` | none found |
| F10 | done | ofm-app/src/navigation/selection.rs, dialogs/mask.rs | `selection_semantics`, `space_marks_on_an_empty_line_and_types_otherwise`, `shift_left_right_extend_by_columns` | Shift+Left/Right act in multi-column (brief) views only, like Left/Right |
| F11 | done | ofm-app/src/cmdline/ | `typed_text_appears_and_plain_cd_navigates`, `history_stepping_restores_the_draft` | none found (Ctrl+Shift+E for history-next, as SPEC now says) |
| F12 | done | ofm-app/src/terminal/ | `shell_cd_moves_panel`, `panel_navigation_syncs_shell_cwd`, `panel_navigation_into_a_non_utf8_directory_syncs_the_shell`, `panel_chords_in_the_terminal_view_reach_the_shell` | cwd sync only for bash/zsh/fish; Enter on the command line feeds a half-typed terminal line (cd sync is blocked there); a program can fake the shell's folder report (ADR-0003) |
| F13 | done | ofm-app/src/dialogs/copy.rs, ofm-jobs/src/copy.rs, ofm-jobs/src/move_.rs | `shift_f6_renames_in_place`, `copy_applies_rename_masks` | Moving a folder that is copied (to another file system, or merged into one that exists) needs `/proc`; a collision with the job's own output reuses the "same file" dialog text |
| F14 | done | ofm-jobs/src/ops/trash.rs, ops/delete.rs | `f8_moves_to_trash_with_trashinfo`, `other_mount_uses_topdir_trash_with_relative_path` | Restore from GNOME Files is a manual check; permanent delete needs `/proc` (checked directory walks) |
| F15 | done | ofm-jobs/src/engine.rs, ofm-app/src/jobs/view.rs | `queued_jobs_run_in_order_parallel_jobs_run_at_once`, `jobs_view_toggles_and_quit_with_running_job_prompts` | none found |
| F16 | done | ofm-app/src/dialogs/conflict.rs | `f5_conflict_answers_skip_overwrite_and_if_newer`, `ctrl_a_in_conflict_dialog_applies_to_all` | none found |
| F17 | done | ofm-jobs/src/copy.rs, fs/real.rs | `copy_roundtrip_preserves_content_mode_mtime_and_created_list`, `sparse_files_stay_sparse` | ownership-as-root path not checked for a test; hard links inside the selection become separate copies, sockets, pipes and devices are skipped (not in the F17 list) |
| F18 | done | ofm-app/src/dialogs/link.rs | `absolute_relative_and_hard` | none found |
| F19 | done | ofm-app/src/dialogs/properties.rs, ofm-jobs/src/ops/size.rs | `only_changed_bits_are_sent`, `f3_on_a_directory_calculates_its_size` | The size walk does not stop at mount points (`F3` on `/` counts `/proc`, `/sys`); chmod/chown need `/proc` |
| F20 | done | ofm-app/src/batchrename/, ofm-jobs/src/rename_batch.rs | `batch_rename_flow_swap_collision_and_undo`, `ctrl_shift_m_swaps_names_with_a_gui_editor_and_undo_restores_them` | Undo matches names, not file identities (decision of 2026-11-27; nothing is overwritten) |
| F21 | done | ofm-viewer/, ofm-app/src/viewer/ | `f3_opens_f4_hex_f7_search_and_esc_closes`, `sparse_ten_gigabyte_file_opens_instantly` | No text selection or copy; case-insensitive text search folds ASCII letters only (regex search is Unicode-aware, ADR-0007); text the file's encoding cannot represent matches nothing; a regex match over 64 KiB that crosses a 1 MiB boundary may be missed |
| F22 | done | ofm-app/src/quickview/ | `quick_view_follows_the_cursor_and_restores_the_panel`, `burst_is_debounced_into_few_events` | none found |
| F23 | done | ofm-app/src/desktop/editor.rs | `visual_before_editor_before_gnome`, `terminal_editor_runs_in_the_embedded_terminal` | none found |
| F24 | done | ofm-search/, ofm-app/src/dialogs/find.rs | `find_scenarios`, `follow_symlinks_descends_and_dedups` | none found |
| F25 | done | ofm-core/src/panelize.rs, ofm-app/src/search/ | `f10_panelizes_results_and_f5_copies_a_real_file`, `panelize_command_shows_output_and_file_ops_work_on_real_files` | none found |
| F26 | done | ofm-vfs/src/archive/, ofm-jobs/src/extract.rs | `zip_navigate_extract_refuse_and_view`, `encrypted_zip_password_dialog_retry_and_remembered`, `several_streams_list_view_and_extract_completely`, `a_damaged_end_of_stream_fails_the_visit`, `damaged_compressed_tar_fails_the_job` | Archives are read-only; over 500 000 entries or path depth 256 they are refused; F3/F4 inside an archive up to 64 MiB; damage in a compressed tar is found only while reading (files extracted before it stay); `.tar.zst` without a frame checksum cannot show it; two joined tar archives show the first; extraction needs `/proc` |
| F27 | done | ofm-app/src/compare/, ofm-core/src/compare.rs | `shift_f2_enter_marks_the_differences_in_both_panels`, `content_mode_marks_files_that_differ_in_bytes` | none found |
| F28 | done | ofm-core/src/menu_expand.rs, ofm-app/src/usermenu/ | `user_menu_keys_run_entries`, `local_menu_needs_trust` | none found |
| F29 | done | ofm-config/src/keymap.rs | `every_preset_covers_every_command_without_conflicts`, `detects_conflicts` | none found |
| F30 | done | ofm-app/src/theme/, ofm-config/src/theme.rs | `chrome_themes_and_session`, `first_match_wins_and_attrs` | See Themes row |
| F31 | done | ofm-app/src/desktop/ | `clipboard_keys_copy_and_move_between_panels`, `dragging_a_file_to_the_other_panel_copies_and_shift_moves` | Exchange with GNOME Files itself is a manual check |
| F32 | done | ofm-app/src/chrome/, widgets/file_list/imp.rs | `menu_bar_switches_closes_and_runs_with_real_keys`, `context_menu_opens_runs_and_closes_with_real_keys`, `spec_gap_behaviours` (function key bar labels after a dialog) | none found |
| F33 | done | ofm-app/src/window/session.rs, navigation/session.rs | `session_survives_a_restart`, `session_state_survives_snapshot_and_restore` | none found |
| Themes | done | ofm-config/defaults/themes/, ofm-app/src/theme/ | `shipped_themes_icons_follow_the_spec`, `high_contrast_replaces_fixed_themes_only`, `the_character_grid_snaps_columns_to_whole_characters`, `spec_gap_behaviours` | High contrast and large text checked only on Xvfb (simulated), not in a GNOME session |

Totals for F01-F33: 33 done, 0 partial, 0 missing. Themes section: done.

## Gaps found by the audit

The eight gaps listed by the first audit are closed (T9.5): Space marks in the Far preset, a failed
mount is shown, SPEC records Ctrl+Shift+E, the mask chords left Alt+M, fixed themes give way to
system colours under high contrast, "Undo batch rename" is in the menu, `retro.monospace_grid`
is used, and the drive menu and free-space label have tests. The function key bar also drops the
held-modifier labels when a dialog opens, and the file lists measure their rows again under
GNOME's large text (`spec_gap_behaviours`).

## Re-verification of 2026-11-28 (T10.2)

Rows F02, F08, F10, F12, F13, F14, F17, F19, F20, F21, F26 and Themes were read again in the code
after the M9 merges. What still holds:

- F02: custom columns come from `config.toml` only (`Settings::from_config`); smoothness is not
  measured and `docs/PERF.md` is not written.
- F08, F14, F31, Themes: the manual checks (a real device to mount, restore from GNOME Files,
  clipboard exchange with GNOME Files, a GNOME session) were not done.
- F10: `select.extend_left` and `select.extend_right` act only in a view with more than one column.
- F12, F13, F14, F19, F26: the operations that go through checked directory handles and anchored
  access need `/proc` (`ofm-jobs/src/fs/walk.rs`, `fs/anchored.rs`).
- F17: no test covers ownership as root.
- F20: `run_rollback` renames by name without an identity check.
- F21, F26: see the rows; the same points are in the user guide's known limitations.

Open notes from `docs/PROGRESS.md` that no longer apply: owner and group columns show names
(`widgets/file_list/format.rs`, `jobs::idnames`), a member can set the group without root rights
(`dialogs/properties.rs`), the viewer window shows the file path, a quick filter is shown in the
status line, and trash uses the shared no-replace rename on NFS and FUSE.
