---
procedure: machine-tmux-sessions
feature: Remote machine tmux session watcher, sidebar sub-rows, one-click attach, and unfocused notifications
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Remote machine tmux sessions test procedure

## 1. Purpose

This procedure tests that Horizon watches registered remote machines for `tmux`
sessions and agent states, shows compact session rows in the sidebar, attaches
with one click, sends unfocused desktop notifications, and stops the watch when
the feature toggle is off.

## 2. Applicability

- Candidate: a build with `horizon_core::machine_watch`, `app::machine_watch`,
  and `app::sidebar::machine_sessions`.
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
   that logs each argument list to
   `/tmp/hz-machine-watch-smoke/notifications.log`.

   Result: The stand-in `notify-send` script exists with mode `0755`.

2. Start a private `tmux` server with two sessions: `build` (plain shell) and
   `job-run` (with pane option `@horizon_state` set to `working`).

   Result: Both `tmux` sessions run on the private `tmux` socket.

3. Start a private loopback `sshd` with a temporary Ed25519 host key, a
   temporary client key, and a pinned `known_hosts` file.

   Result: `sshd` listens on `127.0.0.1` and exposes the private `tmux` socket
   to the authorized client key.

4. Write `<private home>/.horizon/machines.json` with mode `0600` for one
   machine named `gpu-box` that points to the loopback `sshd` port and key.

   Result: `machines.json` exists with mode `0600`.

5. Start `Xvfb :99 -screen 0 1600x1000x24`, `openbox`, a plain non-Horizon
   window, and the candidate with the private home and `--ephemeral`.

   Result: The candidate window opens on `:99` beside the plain window.

## 6. Tasks

### 6.1 MW-1 — Live tmux session list and agent state badges

1. Wait four seconds for the machine watch to connect to `gpu-box`.

   Result: Under `gpu-box` in the sidebar, `build` and `job-run` appear. The
   row `job-run` shows the **Working** badge.

2. Set `@horizon_state` on `job-run` to `blocked` and wait four seconds.

   Result: The row `job-run` updates to the **Needs you** badge in yellow.

### 6.2 MW-2 — One-click attach and focus reuse

1. Click the `build` session row under `gpu-box` in the sidebar.

   Result: One new SSH panel opens in the active workspace and attaches to
   `build`. The `build` row shows an open indicator dot.

2. Create a second workspace or click another panel, then click `build` again.

   Result: Horizon focuses and reveals the open `build` panel and opens no
   duplicate panel.

### 6.3 MW-3 — Unfocused desktop notification and duplicate suppression

1. Click the plain non-Horizon window to move focus away from Horizon.

   Result: No Horizon window has focus.

2. Set `@horizon_state` on `job-run` to `working`, wait three seconds, then set
   `@horizon_state` on `job-run` to `done` and wait six seconds.

   Result: `notifications.log` records one line with `gpu-box · job-run is done`.

3. Click Horizon, click `job-run` to attach a panel, click the plain window
   again, then transition `job-run` from `working` to `blocked` and wait six
   seconds.

   Result: Horizon sends no duplicate remote-watch notification for the
   attached `job-run` session.

### 6.4 MW-4 — Settings toggle stops the remote watch

1. Click **Menu**, then click **Settings**.

   Result: Under **General** > **Features**, **Watch remote tmux sessions** is
   checked.

2. Uncheck **Watch remote tmux sessions** and click **Save**.

   Result: The `tmux` session sub-rows under `gpu-box` clear and the background
   watcher `ssh` child stops.

## 7. Pass criteria

- Every task from 6.1 through 6.4 produces its stated result.
- Both plain `tmux` sessions and agent-state sessions appear under `gpu-box`.
- A second click on an open session focuses the open panel.
- Unfocused remote notifications fire only for unattached sessions.
- When **Watch remote tmux sessions** is unchecked, Horizon stops every watcher
  `ssh` child.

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
