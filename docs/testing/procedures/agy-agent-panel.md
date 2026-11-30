---
procedure: agy-agent-panel
feature: Agy agent panel and Gemini panel retirement
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Agy agent panel test procedure

## 1. Purpose

This procedure proves that Horizon creates, shows, and resumes an Agy agent panel, removes the retired Gemini panel kind from menus and saved settings, and migrates older settings to include the Agy preset.

## 2. Applicability

- Candidate: any debug or release build of Horizon with the Agy agent panel change.
- Platforms: Linux (isolated desktop fixture) and macOS.
- This procedure does not test: Agy cloud authentication, model responses, or saved-session deletion (Agy supports resume and copy ID, not deletion).

## 3. Equipment and preconditions

- Linux host with Xvfb, Openbox, x11vnc, bubblewrap (`bwrap`), `dbus-daemon`, and Python 3.
- A built and frozen candidate `horizon` binary and its `SHA256SUMS` file.
- An external VNC viewer when you watch the isolated desktop live.

## 4. Setup

1. Build and freeze the candidate binary from the task worktree into a fresh temporary directory.

   Result: The temporary directory contains `horizon` and `SHA256SUMS`.

2. Start the isolated desktop fixture with `--native-view` and a fresh state path:

   ```sh
   python3 scripts/device-smoke/serve.py --horizon "$smoke_bin/horizon" \
     --native-view --state /tmp/horizon-agy-smoke
   ```

   Result: The harness prints `lab.json` with `display`, `vnc_address`, and the Horizon process ID.

3. Verify that `/proc/<horizon-pid>/exe` matches the hash in `SHA256SUMS`.

   Result: The two SHA-256 hashes are equal.

## 5. Tasks

### 5.1 AGY-1 — Default preset and Settings menu

1. Open the Settings window with `Ctrl+Shift+,` and select the **Presets** tab.

   Result: The preset list shows an **Agy** preset with alias `ag` and kind **Agy**. The preset list does not show **Gemini CLI** or kind **Gemini**.

2. Open the kind selector of a preset card.

   Result: The list includes **Agy** and does not include **Gemini**.

3. Close the Settings window with `Escape`.

   Result: The canvas returns to focus.

### 5.2 AGY-2 — Create an Agy panel from the workspace menu

1. Open the new-panel menu or command palette (`Ctrl+Shift+K`) and select **Agy**.

   Result: A new panel opens on the canvas with the `AG` badge and title **Agy**.

2. Inspect the panel titlebar and terminal output.

   Result: The panel launches `agy` in the workspace directory with no implicit `--resume` flag. If `agy` is not on `PATH` inside the isolated fixture, the shell prints a clear command-not-found line and the panel remains open and interactive.

### 5.3 AGY-3 — Session resume menu and catalog binding

1. Seed a synthetic `~/.gemini/antigravity-cli/conversation_summaries.db` in the isolated home with one top-level conversation row for the workspace directory and one subagent row (`nesting_depth = 1`).

   Result: The database exists in the isolated home.

2. Right-click the Agy panel titlebar and select **Resume a session**.

   Result: The picker shows the top-level conversation and hides the subagent row. Selecting the conversation restarts the panel with `agy --resume <conversation-id>`.

### 5.4 AGY-4 — Legacy Gemini config migration

1. Seed a version 11 config that contains a `Gemini CLI` preset (`kind: gemini`) and no `Agy` preset, then start Horizon with that isolated home.

   Result: Horizon starts without error, scrubs the retired `gemini` preset, migrates the config to version 12, and adds the default `Agy` preset.

## 6. Pass criteria

- **Agy** appears in default presets, the Settings kind selector, and the new-panel menu with badge `AG`.
- **Gemini** does not appear in default presets, the Settings kind selector, or the new-panel menu.
- Existing configs with `kind: gemini` load without error and migrate to version 12 with the `Agy` preset.
- The Agy session picker reads top-level rows from `conversation_summaries.db` and ignores subagent rows.

## 7. Cleanup

1. Close the isolated Horizon window and stop `serve.py`.

   Result: All fixture processes exit.

2. Delete the temporary binary directory and state directory (`/tmp/horizon-agy-smoke`).

   Result: No fixture files remain.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
