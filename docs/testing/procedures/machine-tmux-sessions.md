---
procedure: machine-tmux-sessions
feature: Remote machine tmux session watcher, attached SSH panel attention badges, jump shortcut attach, and unfocused notifications
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Remote machine tmux sessions test procedure

## 1. Purpose

This procedure tests that Horizon watches registered remote machines for `tmux`
sessions and agent states, shows state badges on sidebar rows and attached SSH
panels, attaches with one click or `Ctrl+Shift+G`, sends unfocused desktop
notifications, and stops the watch when **Watch remote tmux sessions** is off.

## 2. Applicability

- Candidate: a build with `horizon_core::machine_watch`, `app::machine_watch`,
  `app::attention`, and `app::sidebar::machine_sessions`.
- Platforms: Linux and macOS. The steps below use an isolated desktop on Linux
  with a private loopback `sshd` server, a private `tmux` server, and a
  stand-in `notify-send` script.
- This procedure does not test paid cloud compute providers.

## 3. Safety

> **CAUTION:** REMOVE ONLY THE PRIVATE TEST FOLDER THAT YOU CREATED FOR THIS
> RUN. `rm -rf` deletes every file in that folder and nothing can restore it.

## 4. Equipment and preconditions

- A Linux computer with `Xvfb`, `openbox`, `xdotool`, `sshd`, `ssh`,
  `ssh-keygen`, and `tmux`.
- A frozen candidate and its SHA-256 digest.
- A new private folder `/tmp/hz-machine-watch-smoke` that this run owns.

## 5. Setup

1. Create `/tmp/hz-machine-watch-smoke/bin/notify-send` as an executable script
   that writes each argument list to
   `/tmp/hz-machine-watch-smoke/notifications.log`.

   Result: The stand-in `notify-send` script exists with mode `0755`.

2. Start a private `tmux` server with two sessions: `build` (plain shell) and
   `job-run` (with `@horizon_state` set to `working`).

   Result: Both `tmux` sessions run on the private `tmux` socket.

3. Start a private loopback `sshd` with a temporary Ed25519 host key, a
   temporary client key, and a pinned `known_hosts` file.

   Result: `sshd` listens on `127.0.0.1` and exposes the private `tmux` socket
   to the authorized client key.

4. Write `<private home>/.horizon/machines.json` with mode `0600` for one
   machine named `gpu-box` that points to the loopback `sshd` port and key.

   Result: `machines.json` exists with mode `0600`.

5. Start `Xvfb :99 -screen 0 1600x1000x24`, `openbox`, a plain X11 window, and
   the frozen candidate with the private home and `--ephemeral`.

   Result: The candidate window opens on `:99` beside the plain window.

## 6. Tasks

### 6.1 MW-1 — Live tmux session list and agent state badges

1. Wait four seconds for the machine watch to connect to `gpu-box`.

   Result: Under `gpu-box` in the sidebar, `build` and `job-run` appear. The
   row `job-run` shows the **Working** badge.

2. Set `@horizon_state` on `job-run` to `blocked`.

   Result: The `tmux` pane option `@horizon_state` on `job-run` is `blocked`.

3. Wait four seconds.

   Result: The row `job-run` shows the **Needs you** badge in yellow.

4. If `gpu-box` has a price, set `@horizon_state` on `job-run` to `done` and
   wait four seconds.

   Result: No session on `gpu-box` is in **Working** or **Needs you**, and the
   right text on the `gpu-box` row shows `Idle` with the idle time in yellow.

### 6.2 MW-2 — Jump shortcut attach and attached SSH panel attention badges

1. Click the candidate window.

   Result: The candidate window has focus.

2. Press `Ctrl+Shift+G`.

   Result: Horizon opens an SSH panel attached to `job-run` on the board, shows
   **needs you** on the workspace row, and shows **Needs you** on the panel row.

3. Set `@horizon_state` on `job-run` to `working`.

   Result: The `tmux` pane option `@horizon_state` on `job-run` is `working`.

4. Wait four seconds.

   Result: The workspace row shows **working** and the attached panel row shows
   **Working**.

5. Click the `build` session row under `gpu-box`.

   Result: One new SSH panel opens and focuses `build`.

6. Click the `build` session row under `gpu-box` a second time.

   Result: Horizon focuses the open `build` panel and opens no duplicate panel.

7. Set `@horizon_state` on `job-run` to `done`.

   Result: The `tmux` pane option `@horizon_state` on `job-run` is `done`.

8. Wait four seconds.

   Result: Because `build` holds focus instead of `job-run`, the attached
   `job-run` panel row shows **Done** and the workspace row shows **done**.

9. Press `Ctrl+Shift+G`.

   Result: Horizon focuses the attached `job-run` panel and clears **Done** to
   idle.

### 6.3 MW-3 — Unfocused desktop notifications for attached and unattached sessions

1. Close the `job-run` panel on the board.

   Result: Only `build` stays open on the board, while `job-run` continues on
   `gpu-box` as an unattached session.

2. Click the plain window to move focus away from the candidate window.

   Result: The candidate window does not have focus.

3. Set `@horizon_state` on `job-run` to `working`.

   Result: The `tmux` pane option `@horizon_state` on `job-run` is `working`.

4. Wait three seconds.

   Result: The machine watch observes `job-run` in the `working` state.

5. Set `@horizon_state` on `job-run` to `done`.

   Result: The `tmux` pane option `@horizon_state` on `job-run` is `done`.

6. Wait six seconds.

   Result: `notifications.log` records one line with `gpu-box · job-run is done`.

7. Click the `job-run` session row in the candidate window.

   Result: Horizon opens an SSH panel attached to `job-run`.

8. Click the plain window to move focus away from the candidate window.

   Result: `job-run` has an attached SSH panel and the candidate window does not
   have focus.

9. Set `@horizon_state` on `job-run` to `working`.

   Result: The `tmux` pane option `@horizon_state` on `job-run` is `working`.

10. Wait three seconds.

    Result: The machine watch observes `job-run` in the `working` state.

11. Set `@horizon_state` on `job-run` to `blocked`.

    Result: The `tmux` pane option `@horizon_state` on `job-run` is `blocked`.

12. Wait six seconds.

    Result: `notifications.log` records one line with
    `job-run · gpu-box needs you` and records no duplicate line.

### 6.4 MW-4 — Settings toggle stops the remote watch

1. Open **Settings** from the toolbar **Menu**.

   Result: Under **Agents** > **Remote machines**, **Watch remote tmux sessions** is
   selected.

2. Clear **Watch remote tmux sessions**.

   Result: **Watch remote tmux sessions** is cleared.

3. Click **Save**.

   Result: The `tmux` session sub-rows under `gpu-box` clear and the watcher
   `ssh` child stops.

## 7. Pass criteria

- Every task from 6.1 through 6.4 produces its stated result.
- Both plain `tmux` sessions and agent-state sessions appear under `gpu-box`.
- A connected priced machine with no **Working** or **Needs you** session shows
  its `Idle` marker in yellow on the machine row.
- `Ctrl+Shift+G` attaches an unattached remote session in **Needs you** or
  **Done** and cycles to an attached SSH panel.
- Attached SSH panels show **Needs you**, **Working**, and **Done** in the
  workspace sidebar and clear **Done** when focused or visited.
- Unfocused remote transitions notify once for both unattached and attached
  sessions.
- When **Watch remote tmux sessions** is off, Horizon stops every watcher `ssh`
  child.

## 8. Cleanup

1. Stop the candidate, the plain window, `sshd`, the private `tmux` server,
   `openbox`, and `Xvfb` on `:99`.

   Result: All test processes exit.

> **CAUTION:** REMOVE ONLY `/tmp/hz-machine-watch-smoke`. `rm -rf` deletes every
> file in that folder and nothing can restore it.

2. Run `rm -rf /tmp/hz-machine-watch-smoke`.

   Result: `/tmp/hz-machine-watch-smoke` is gone.

## 9. Record of results

Record the results and candidate SHA-256 in the pull request body, or write a
report in `docs/testing/reports/` when the run must be kept.
