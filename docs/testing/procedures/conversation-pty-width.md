---
procedure: conversation-pty-width
feature: fixed PTY width for Conversation view
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Fixed PTY width test procedure

## 1. Purpose

This procedure proves the policy, lifecycle wiring, scaled Terminal view,
horizontal and short-panel vertical scroll, cursor follow, Settings control,
default `fixed` migration, and release gate for
`features.conversation_pty_width` (`CONV-45` through `CONV-47`, `CONV-53`
through `CONV-57`, `CONV-60`, `CONV-62`).

## 2. Applicability

- Candidate: a source build of Horizon with `features.conversation_pty_width`
  defaulted to `fixed` at config version 18 (`CURRENT_CONFIG_VERSION = 18`)
  and wired through `crates/horizon-ui/src/terminal_widget/pty_size.rs`,
  `crates/horizon-ui/src/terminal_widget/grid_viewport.rs`,
  `crates/horizon-ui/src/terminal_widget/scroll_state.rs`, and
  `crates/horizon-ui/src/app/settings/`.
- Platforms: Linux with an isolated desktop (`Xvfb` and `openbox`) and macOS
  unit, widget, migration, and stand-in desktop checks.
- API-key-backed real-agent checks in `CPW-12` run only on an authorized host
  with credentials supplied strictly through the agent process environment. On
  hosts where API keys are not authorized, `CPW-12` runs the stand-in lane and
  records the real-agent gap in the report.

## 3. Safety

> **CAUTION:** DO NOT RUN THIS PROCEDURE ON A DESKTOP IN USE. Use an isolated
> desktop with a private home and private `HORIZON_HOME` so the test cannot
> touch other Horizon sessions.

## 4. Equipment and preconditions

- A frozen candidate with its SHA-256 recorded.
- `cargo`, `cargo-nextest`, `python3`, `sqlite3`, `Xvfb`, `openbox`, `xdotool`,
  and `xwininfo`.
- A disposable state path with permissions `0700` on its private `HORIZON_HOME`.
- A stand-in agent script that prints synthetic Claude output, queries
  `TIOCGWINSZ` on startup and on each `SIGWINCH`, and appends JSON lines to a
  log file.

## 5. Setup

1. Build the candidate with `cargo build --locked --bin horizon`.

   Result: `target/debug/horizon` builds with exit code `0`.

2. Copy `target/debug/horizon` into a task-owned directory and record its
   SHA-256.

   Result: the frozen candidate exists and has a recorded SHA-256 hash.

3. Create two private homes under the state path, one for `fixed` and one for
   `follow_panel`.

   Result: each private home has an empty `.horizon` directory with mode `0700`.

4. Write `settings.sqlite` in each private `.horizon` directory with
   `features.conversation_view` set to `true`, `shortcuts.toggle_conversation_view`
   set to `Alt+Shift+V`, and `features.conversation_pty_width` set to `fixed` in
   the first store and `follow_panel` in the second store.

   Result: each store contains two workspaces, with a narrow `520x340` `claude`
   panel that runs the stand-in agent script in the first workspace.

## 6. Tasks

### 6.1 CPW-01: Single-helper guard and follow_panel parity

1. Run the single-helper audit and `follow_panel` oracle tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     no_production_ui_path_bypasses_single_pty_grid_helper \
     direct_pty_resize_without_helper_is_caught_by_origin_audit \
     follow_panel_replays_exact_pty_resize_messages_matching_main_oracle
   ```

   Result: all 3 tests pass with exit code `0`.

### 6.2 CPW-02: Precedence and sync checks

1. Run the precedence test and the sync suite:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     precedence_mirror_then_remote_fit_lease_then_fixed_policy_across_ui_and_headless
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-core -p horizon-ui -- sync
   ```

   Result: all tests pass with exit code `0`.

### 6.3 CPW-03: Lifecycle matrix and startup tests

1. Run the full lifecycle matrix, entry-latch, and startup tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     table_driven_matrix_across_kinds_entry_setting_and_surfaces \
     entered_latch_decides_never_current_view_alone_including_fallback \
     new_and_restarted_panels_start_at_floor_with_zero_startup_resize \
     restored_panels_start_at_floor_with_zero_startup_resize
   ```

   Result: all 4 tests pass with exit code `0`.

### 6.4 CPW-04: Isolated desktop SIGWINCH comparison

1. Start `Xvfb` on a free display at `1920x1400x24` and start `openbox` on that
   display.

   Result: the isolated desktop runs without errors.

2. Launch the frozen candidate with the `fixed` private home and check that
   `/proc/<pid>/exe` matches the recorded SHA-256.

   Result: the stand-in agent logs a `start` event at `30x120` with `0`
   `SIGWINCH` signals.

3. Drag the panel corner grip across three narrow sizes (`370x260`, `860x480`,
   and `470x320`), then drag wide (`1180x620`), then drag back narrow
   (`520x340`).

   Result: the three narrow drags send `0` `SIGWINCH` signals and keep `30x120`.
   The wide drag grows the PTY above `30x120`, and the drag back returns the PTY
   to `30x120`.

4. Press `Alt+Shift+V` two times to switch to Terminal view and back to
   Conversation view.

   Result: the view switch sends `0` `SIGWINCH` signals and keeps `30x120`.

5. Press `F11` to enter fullscreen and press `Escape` to leave fullscreen.

   Result: fullscreen grows the PTY above `30x120`, and exit returns the PTY to
   `30x120`.

6. Click **Detach** on the workspace toolbar, then drag the panel across three
   narrow sizes (`390x270`, `690x380`, and `470x310`) inside the detached
   window.

   Result: the detached window opens, the narrow drags resize the panel, and the
   agent receives `0` `SIGWINCH` signals while it keeps `30x120`.

7. Close the candidate window cleanly and launch the frozen candidate again with
   the same private home.

   Result: the saved session restores the panel at `30x120` with `0` `SIGWINCH`
   signals.

8. Repeat steps 2 through 7 with the `follow_panel` private home.

   Result: startup and restart each send `1` `SIGWINCH`, every narrow drag on
   the board and in the detached window sends `SIGWINCH` and resizes below `120`
   columns, and total `SIGWINCH` count is much higher than in `fixed`.

### 6.5 CPW-05: Default fixed and v17 to v18 migration

1. Run the default value, store migration, and table migration tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-core -- \
     conversation_pty_width_defaults_to_fixed_and_round_trips \
     settings_store_conversation_pty_width_migrates_old_stores_once_and_keeps_v18_follow_panel \
     config_migration::tests::conversation_pty_width
   ```

   Result: all 7 tests pass and show that a fresh store defaults to `fixed` at
   config version 18, every store below version 18 (absent, `follow_panel`, or
   `fixed`) migrates once to `fixed`, an explicit `follow_panel` saved at
   version 18 or above stays across reloads and reruns, and a store written by
   a newer config version (above 18) is not modified.

### 6.6 CPW-06: Scaled Terminal view widths in dark and light themes

1. Run the geometry table, round-trip, and narrow-drag unit tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     grid_viewport_fit_width_then_scroll_table \
     pixel_cell_round_trip_fit_width_then_scroll \
     horizontal_scrollbar_reserves_height_only_and_clears_resize_grip \
     narrow_drag_in_terminal_view_sends_zero_pty_resizes \
     shell_and_never_entered_agent_panels_stay_exact_without_horizontal_bar
   ```

   Result: all 5 tests pass with exit code `0`.

2. On the isolated desktop with `fixed` set, open the agent panel in Terminal
   view and drag its width through `120`, `80`, `62`, `60`, `50`, and `40`
   columns in dark theme, then repeat in light theme.

   Result: widths `120` through `60` show all 120 columns scaled without a
   horizontal scrollbar; widths `50` and `40` stay at `6.5 pt` with a
   horizontal scrollbar clear of the resize grip; PTY size stays `30x120` with
   `0` `SIGWINCH` signals.

### 6.7 CPW-07: Horizontal scroll, input-armed follow, and wheel table

1. Run the horizontal follow, trace-replay, and wheel-table tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     band_move_table \
     trace_replay_typing_keeps_caret_in_window \
     trace_replay_streaming_never_moves_without_input \
     trace_replay_enter_returns_to_caret \
     armed_transient_is_corrected_by_next_batch \
     key_without_echo_moves_in_key_frame \
     manual_scroll_disarms_and_key_rearms \
     first_overflow_frame_arms_once \
     mouse_report_and_local_scroll_do_not_arm \
     horizontal_scrollbar_drag_wheel_and_typing_repaint_budget \
     wheel_table_covers_mouse_and_alt_scroll_horizontal_overflow \
     wheel_table_covers_plain_and_shift_horizontal_overflow \
     horizontal_overflow_exhaustion_tracks_col0_limits_and_shift_wheel
   ```

   Result: all 13 tests pass with exit code `0`.

2. Compare a `40`-column panel (`visible_cols = 74`, `max_col0 = 46`, `M = 4`)
   against these expected values for Claude Code and Codex:

   | State | Claude Code (hidden cursor at caret) | Codex (shown cursor, sync output) |
   |---|---|---|
   | Idle after start | caret col 2, `col0 = 0` | caret col 2, `col0 = 0` |
   | Type 107-character line | `col0 = 0` through col 69, then `caret - 69` to `40` | same values |
   | Line wrap to col 2 | `col0 = 0` on echo frame | same |
   | Press Enter | `col0 = 0` on echo, disarms on first quiet frame | `col0 = 0` after cleared composer chunk, then disarms |
   | Program output stream | disarmed: `col0` stays fixed | disarmed: `col0` stays fixed |
   | Permission prompt | appears without input: `col0` stays fixed | same |
   | Manual scroll right, then key | view returns to caret in the key frame | same |

   Result: both programs match every row with zero sideways jumps on streaming
   output.

3. Note for macOS wheel input: on macOS, `Shift` plus a notched mouse wheel
   arrives as a horizontal delta, so under mouse reporting it scrolls columns,
   while `Shift` plus a vertical trackpad swipe scrolls local rows.

4. Open a pager (`less`) and a hidden-cursor TUI (`htop`) inside a `40`-column
   fixed agent panel, scroll right by hand, and observe output and key presses.

   Result: program output alone never moves `col0`; a key in `less` returns
   `col0` to `0` (bottom-left cursor); a key in `htop` moves only if the parked
   cell sits outside the band.

### 6.8 CPW-08: Mouse reports, selection, links, and IME when scrolled

1. Run the scaled interaction unit tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     mouse_report_names_cell_under_pointer_when_scrolled \
     selection_spans_scrolled_out_columns \
     link_and_ctrl_click_hit_scrolled_cell \
     ime_rect_tracks_scaled_scrolled_cursor
   ```

   Result: all 4 tests pass with exit code `0`.

2. In a `40`-column fixed agent panel on the isolated desktop, scroll right,
   drag a selection past the right edge and copy, plain-click an OSC 8 link,
   and `Ctrl`+click a file path in the scrolled region.

   Result: copied text matches the grid slice across scrolled-out columns, and
   both clicks hit the exact cell under the pointer.

### 6.9 CPW-09: Short-panel vertical scroll, combined range, and narrow+short interplay

1. Run the short-panel vertical scroll, combined range, scrollbar, trace-replay,
   and interplay tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     combined_vertical_position_table \
     vertical_follow_rules \
     trace_replay_vertical_follow_keeps_input_and_output_visible \
     vertical_scrollbar_thumb_size_and_position_over_combined_range \
     height_drag_below_30_rows_sends_zero_sigwinch_and_keeps_base_cell_size \
     short_panel_wheel_and_keys_follow_section_35_including_alt_screen_and_mouse_mode \
     selection_and_copy_span_rows_scrolled_out_at_bottom_and_top \
     hit_testing_link_file_and_mouse_report_with_vertical_horizontal_and_scale \
     ime_rect_tracks_scaled_vertical_and_horizontal_offset_and_falls_back_when_offscreen \
     search_jump_reveals_row_in_short_panel_and_holds_against_follow \
     short_panel_manual_scroll_holds_during_streaming_and_key_returns_to_input \
     shell_never_entered_and_follow_panel_stay_exact_when_short \
     narrow_and_short_panel_interplay_bars_diagonal_wheel_and_scrollbar_drag \
     vertical_overflow_exhaustion_and_sixty_idle_frames_with_short_panels
   ```

   Result: all 14 tests pass with exit code `0`.

2. On the isolated desktop with `fixed` set, open a fixed-width agent panel in
   Terminal view and shorten it to `12` visible rows.

   Result: rows scroll through one vertical scrollbar and do not clip, the PTY
   stays at `30x120` with `0` `SIGWINCH` signals, and the input box stays
   visible.

3. Stream multi-line output, then scroll up by hand while output continues, then
   press a key.

   Result: the viewport follows the streamed tail with zero backward jumps,
   holds its position after the manual scroll, and returns to the live input
   box on the key press.

4. Narrow the same `12`-row panel below `60` columns (for example `40` columns).

   Result: both vertical and horizontal scrollbars appear clear of the resize
   grip, diagonal wheel input moves both axes, and PTY dimensions remain
   `30x120` with `0` `SIGWINCH` signals.

### 6.10 CPW-10: Board zoom and detached window

1. Run the resize-grip clearance test across zoom factors:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     the_horizontal_scrollbar_stays_clear_of_the_grip_at_each_zoom
   ```

   Result: the test passes with exit code `0`.

2. On the isolated desktop, zoom the board to `50%` and `200%` on a `40`-column
   fixed agent panel, then detach the workspace and resize the panel narrow in
   the detached window.

   Result: the horizontal scrollbar stays clear of the resize grip at each zoom
   factor, and the detached window keeps `30x120` with `0` `SIGWINCH` signals.

### 6.11 CPW-11: Settings control, search, live toggle, and idle budget

1. Run the Settings control, search keyword, live toggle, and zero-idle-repaint
   tests:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-ui -- \
     agents_section_renders_keep_wide_terminal_only_when_conversation_view_on_and_persists \
     fresh_default_store_latches_agent_panel_and_settings_toggle_resizes_terminal_live \
     settings_window_open_and_closed_request_zero_idle_repaints_with_default_fixed \
     search_filter_matches_wide_terminal_keywords_only_when_conversation_view_on
   ```

   Result: all 4 tests pass with exit code `0`.

2. On the isolated desktop with a fresh store (no `settings.sqlite`), open an
   agent panel, narrow it to `40` columns, then open **Settings > Agents**.

   Result: the **LOCAL AGENTS** card displays **Keep a wide terminal in agent
   panels** switched on directly under **Conversation view for agent panels**,
   and searching `wide`, `terminal`, `width`, `columns`, or `scaled` finds
   **Agents** only while **Conversation view for agent panels** is on.

3. Toggle **Keep a wide terminal in agent panels** off and close Settings.

   Result: the narrow agent panel sends one resize to match its panel width,
   removes the horizontal scrollbar, persists `follow_panel` at config version
   18, and keeps `follow_panel` after restart.

### 6.12 CPW-12: Eight-step release gate (real agents on Linux, stand-in on macOS)

> **CAUTION:** DO NOT PRINT, LOG, OR COPY API KEYS. Pass each key only as an
> environment variable of the agent process on an authorized host, scan
> produced files for key prefixes, and delete every private home after the run.
> Do not copy API keys to hosts where keys are not authorized.

1. Start the isolated desktop with a private home (`0700`), a synthetic
   repository, `features.conversation_view` set to `true`, and
   `features.conversation_pty_width` set to `fixed` in a version 18 store.

   Result: the frozen candidate launches with a recorded binary SHA-256.

2. On Linux with real Claude Code (cheapest model) and real Codex (cheapest
   model), run all 8 gate steps for each program and record PTY resize counts
   (`SIGWINCH`), Conversation blocks against the agent transcript (duplicates
   and missing blocks), and the step-specific observations:
   - **Step 1:** Narrow drag `119 -> 40 -> 119` columns while the agent
     streams. Expected: `0` `SIGWINCH`, PTY stays `30x120`, zero sideways
     horizontal-scrollbar jump while streaming, `0` duplicate and `0` missing
     blocks.
   - **Step 2:** Switch Conversation <-> Terminal `10` times in a `50`-column
     panel. Expected: `0` `SIGWINCH`, PTY stays `30x120`, `0` duplicate and `0`
     missing blocks.
   - **Step 3:** Run a `30`-turn session with small tool calls and terminal
     history above `2,000` lines, then scroll up into scrollback and back to
     the bottom in Terminal view. Expected: `0` `SIGWINCH`, history above
     `2,000` lines, scrollback moves and returns cleanly, `0` duplicate and `0`
     missing blocks against the transcript, approximate token usage recorded.
   - **Step 4:** Answer a permission card in Conversation view, then answer a
     permission prompt in a `40`-column Terminal view at a non-zero `col0`, and
     verify a mouse click in Terminal view at a non-zero `col0` selects the
     option under the pointer (testing with an SGR mouse-reporting menu on the
     same frozen candidate when the inline agent does not enable terminal mouse
     reporting). Expected: `0` `SIGWINCH`, both commands execute, and the
     scrolled click selects the option under the pointer.
   - **Step 5:** Close and relaunch Horizon with the panel in Conversation
     view, then again in Terminal view. Expected: Conversation-view restore
     starts at `30x120` with `0` `SIGWINCH`; Terminal-view restore follows the
     documented entry-latch-across-restart rule until switching back to
     Conversation view latches `30x120`.
   - **Step 6:** Detach the workspace into a second window, resize the detached
     window narrow, and reattach it. Expected: `0` `SIGWINCH`, PTY stays
     `30x120`, `0` duplicate and `0` missing blocks.
   - **Step 7:** Enter panel fullscreen (`F11`) and exit (`Escape`). Expected:
     exact documented resizes (grow to fullscreen dimensions on enter, return
     to `30x120` floor on exit) and `0` duplicate or missing blocks.
   - **Step 8:** Open `/model` (or another full-height overlay) in a `15`-row
     short panel in Terminal view, navigate it, and dismiss it. Expected: `0`
     `SIGWINCH`, PTY stays `30x120`, overlay stays visible and usable, `0`
     duplicate and `0` missing blocks.

   Result: all 8 steps pass for both real programs, and a secret scan of logs
   and result files finds `0` matches.

3. On macOS (no API keys copied), build the candidate, run the migration and
   UI test suites, verify `v17 -> v18` migration and `v18` `follow_panel`
   preservation on the frozen binary, and run Steps `1`, `2`, `5`, `6`, and `7`
   in a private home with a synthetic streaming stand-in agent without touching
   any running Horizon server or real settings store.

   Result: build, tests, migration, and stand-in Steps `1`, `2`, `5`, `6`, and
   `7` pass; the report records explicitly which gate steps macOS did not run
   with a real program.

### 6.13 CPW-13: Profiling comparison against main

1. Build `main` and the candidate with
   `cargo build --profile profiling --features trace-profiling` and freeze both
   executables.

   Result: both frozen candidates build with recorded SHA-256 hashes.

2. Run workload-matched traces (`HORIZON_TRACE_SPANS=1 RUST_LOG=info`) on the
   isolated desktop for: idle scaled and short panels, pointer move over a
   short fixed terminal and empty board, vertical scroll in a short fixed panel,
   text input, output stream in a short fixed panel, and a width or height drag
   inside the floor.

   Result: normalized per-call `avg_us` for key UI spans shows no regression
   above noise, idle panels request zero extra repaints, and floor drags keep
   `0` PTY resizes and `0` glyph-atlas epoch resets.

## 7. Pass criteria

- `CPW-01` through `CPW-03`, `CPW-05` through `CPW-11` automated checks pass
  with exit code `0` on Linux and macOS.
- `CPW-04`, `CPW-11`, `CPW-12`, and `CPW-13` pass on the isolated desktop with
  recorded candidate SHA-256, `SIGWINCH` counts, real-agent results, macOS
  stand-in results and gap disclosure, and span `avg_us` comparisons.

## 8. Cleanup

1. Stop the candidate, `openbox`, and `Xvfb` processes for this run.

   Result: no fixture process remains active.

2. Delete the disposable state path and temporary logs.

   Result: the state path no longer exists on disk.

## 9. Record of results

Put the measured `SIGWINCH` table and candidate SHA-256 in the pull request
body or in a report under `docs/testing/reports/`. Keep private host names,
machine paths, and credentials out of the repository.
