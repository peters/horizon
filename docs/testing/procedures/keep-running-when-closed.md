---
procedure: keep-running-when-closed
feature: Main-window close confirmation, hidden keep-running mode, and second-start wake
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Window close and keep-running test procedure

## 1. Purpose

This procedure verifies what closing the main window does for all three values
of `features.when_window_closes` (`Ask`, `Keep Horizon running`, `Quit
Horizon`), verifies `Menu > Quit Horizon`, verifies waking a hidden window from
a second `horizon` start, verifies the over-window confirmation when closing all
panels of a workspace, and verifies that a window without a session lease never
hides.

## 2. Applicability

- Candidate: any build with `features.when_window_closes` and `window_wake`.
- Platforms: Linux on X11, Linux on Wayland, and macOS. On Wayland, window
  hiding is unsupported, so closing the window exits Horizon without asking.

## 3. Safety

> **CAUTION:** Steps that select **End them and quit**, **Quit**, **Quit
> Horizon**, or **Close all panels** end running terminal and agent programs in
> Horizon. Run this procedure only in an isolated test home or when no
> unsaved work is open.

## 4. Equipment and preconditions

- A frozen candidate binary and its SHA-256.
- An isolated desktop fixture (`scripts/device-smoke/serve.py --native-view`
  with `--saved-session` for persistent-session steps, and without
  `--saved-session` for the ephemeral-window step) or a local desktop with a
  private `HORIZON_HOME`.

## 5. Setup

1. Start Horizon with a persistent session (`--saved-session` in the fixture)
   and open Settings (`Menu > Settings`).

   Result: Under **General > Features**, **When the window is closed** shows
   three radio options (`Ask`, `Keep Horizon running`, `Quit Horizon`) with
   **Ask** selected.

## 6. Tasks

### 6.1 KR-1 — Ask mode with no running programs

1. Close all terminal panels so no local program runs, then click the window
   close button.

   Result: Horizon exits immediately with no dialog.

### 6.2 KR-2 — Close confirmation with running programs

1. Start Horizon again with at least one running terminal panel, then click the
   window close button.

   Result: The window stays open and the **Close Horizon?** modal appears above
   the toolbar and sidebar, showing the running-program count, accent primary
   button **Keep running in the background** with its help line, red **End them
   and quit**, plain **Cancel**, and **Remember this choice**.

2. Press `Escape` (or click **Cancel** or outside the modal).

   Result: The modal closes, the window stays open, and the terminal program
   keeps running.

### 6.3 KR-3 — Keep running hidden and wake on second start

1. Click the window close button again and press `Enter` (or click **Keep
   running in the background**).

   Result: The main window hides while the Horizon process and its terminal
   programs remain running.

2. Launch `horizon` a second time against the same `HORIZON_HOME`.

   Result: The second process prints `Horizon shows its window.` and exits with
   status `0`. The hidden main window reappears and raises to the front with
   the terminal program still running.

### 6.4 KR-4 — Remember this choice and Settings radio values

1. Close the main window, check **Remember this choice**, and click **Keep
   running in the background**. Wake the window with a second start and open
   Settings.

   Result: **When the window is closed** is now set to **Keep Horizon running**.
   Closing the window hides immediately without asking.

2. Switch **When the window is closed** to **Quit Horizon** and save. Close the
   main window while a terminal program runs.

   Result: Horizon exits immediately without showing a dialog.

### 6.5 KR-5 — Menu Quit Horizon

1. Start Horizon with a running terminal panel, open **Menu**, and click **Quit
   Horizon**.

   Result: The modal shows `End 1 program and quit?` (or the running count),
   red **Quit**, and plain **Cancel** (no **Keep running** button). Pressing
   `Enter` does nothing; clicking **Quit** ends Horizon.

### 6.6 KR-6 — Ephemeral window without a session lease

1. Start Horizon with `--ephemeral` and a running terminal panel. Open Settings
   and inspect **When the window is closed**.

   Result: **Keep Horizon running** is disabled with the explanation that this
   window cannot be shown again by a new start. Any previously saved setting
   remains unchanged.

2. Close the main window while the terminal program runs.

   Result: The **Close Horizon?** modal shows only **End them and quit** and
   **Cancel** (no **Keep running in the background** or **Remember this
   choice**), and pressing `Enter` does nothing.

### 6.7 KR-7 — Close all panels confirmation

1. Right-click a workspace with one or more panels in the sidebar and click
   **Close All Panels**.

   Result: An over-window modal asks `Close N panels in <name>?` above the
   toolbar and sidebar. Clicking **Cancel** or pressing `Escape` keeps all
   panels open; clicking **Close all panels** closes them.

## 7. Pass criteria

- 6.1 exits without asking when zero local programs run.
- 6.2 shows the **Close Horizon?** modal above chrome and cancels cleanly on
  `Escape`/Cancel/backdrop.
- 6.3 hides the window on `Enter`, keeps terminals alive, and restores the
  window cleanly on a second `horizon` start (`Horizon shows its window.`, exit
  status `0`).
- 6.4 persists **Remember this choice** and honors **Keep Horizon running** and
  **Quit Horizon**.
- 6.5 asks on **Menu > Quit Horizon** while programs run and never quits on
  `Enter`.
- 6.6 prevents `--ephemeral` windows from hiding or selecting **Keep Horizon
  running** while preserving the stored preference.
- 6.7 confirms **Close All Panels** over the window without destroying panels on
  `Escape` or `Enter`.

## 8. Cleanup

1. Quit the test Horizon process and stop the isolated desktop fixture.

## 9. Record of results

Record test evidence in the pull request body (or under `docs/testing/reports/`
for retained runs).
