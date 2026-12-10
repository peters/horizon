---
procedure: conversation-pty-width
feature: fixed PTY width for Conversation view
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Fixed PTY width test procedure

## 1. Purpose

This procedure proves the panel lifecycle wiring for
`features.conversation_pty_width` (`CONV-45`, `CONV-46`, `CONV-53`, and
`CONV-54`). It compares `SIGWINCH` counts and PTY dimensions between `fixed`
and `follow_panel` across startup, drags, view switches, fullscreen, detached
windows, and restart.

## 2. Applicability

- Candidate: a source build of Horizon with `features.conversation_pty_width`
  wired through `crates/horizon-ui/src/terminal_widget/pty_size.rs`.
- Platforms: Linux with an isolated desktop (`Xvfb` and `openbox`).
- This procedure does not test: scaled Terminal view, horizontal scroll, or the
  **Settings > Agents** control. Those parts belong to pull request 3.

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

### 6.5 CPW-05: Default setting stays follow_panel

1. Run the settings store default test:

   ```sh
   RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-core -- \
     settings_store_conversation_pty_width_defaults_on_old_store_and_round_trips
   ```

   Result: the test passes and shows that a store without the key loads as
   `follow_panel`.

## 7. Pass criteria

- `CPW-01`, `CPW-02`, `CPW-03`, and `CPW-05` pass with exit code `0`.
- In `CPW-04`, `fixed` records `0` `SIGWINCH` signals on startup, narrow root
  drags, view switch, detach open, narrow detached drags, and restart restore,
  and keeps `30x120` at every narrow step.
- In `CPW-04`, `follow_panel` records nonzero `SIGWINCH` signals on every narrow
  drag and resizes below `120` columns.

## 8. Cleanup

1. Stop the candidate, `openbox`, and `Xvfb` processes for this run.

   Result: no fixture process remains active.

2. Delete the disposable state path and temporary logs.

   Result: the state path no longer exists on disk.

## 9. Record of results

Put the measured `SIGWINCH` table and candidate SHA-256 in the pull request
body or in a report under `docs/testing/reports/`. Keep private host names,
machine paths, and credentials out of the repository.
