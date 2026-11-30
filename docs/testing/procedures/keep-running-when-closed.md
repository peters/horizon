---
procedure: keep-running-when-closed
feature: Main-window close modal, hidden keep-running mode, and second-start wake
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Window close and keep-running test procedure

## 1. Purpose

This procedure tests what main-window close does for all three values of
`features.when_window_closes` (`Ask`, `Keep Horizon running`, and
`Quit Horizon`). It also tests `Menu > Quit Horizon`, the one-time hide notice,
terminal query answers while hidden, second-start window wake, workspace panel
close prompts, and ephemeral windows without a session lease.

## 2. Applicability

- Candidate: any build with `features.when_window_closes`, `window_wake`,
  `notify`, and `undrawn`.
- Platforms: Linux on X11, Linux on Wayland, and macOS. On Wayland, window hide
  is unsupported, so main-window close exits Horizon without a prompt.

## 3. Safety

> **CAUTION:** DO NOT CLICK **End them and quit**, **Quit**, **Quit Horizon**,
> OR **Close all panels** IN A REAL WORK SESSION. THOSE ACTIONS STOP LOCAL
> TERMINAL AND AGENT PROGRAMS. RUN THIS PROCEDURE ONLY IN A PRIVATE
> `HORIZON_HOME`.

## 4. Equipment and preconditions

- A frozen candidate `horizon` binary and its SHA-256 digest.
- An isolated X11 desktop (`Xvfb` and `openbox`) or a local desktop with a
  private `HORIZON_HOME` and a stand-in `notify-send` log when you test on
  Linux.

## 5. Setup

1. Start Horizon with a saved session in the private `HORIZON_HOME`, then open
   `Menu > Settings`.

   Result: Under `General > Features`, `When the window is closed` shows three
   options (`Ask`, `Keep Horizon running`, and `Quit Horizon`) with `Ask`
   selected.

## 6. Tasks

### 6.1 KR-1 — Ask mode with zero local programs

1. Close all terminal panels so zero local programs run, then click the window
   close button.

   Result: Horizon exits at once with no modal.

### 6.2 KR-2 — Close modal with active programs

1. Start Horizon again with one active terminal panel, then click the window
   close button.

   Result: The window stays open and the `Close Horizon?` modal opens above the
   toolbar and sidebar with `Keep running in the background`, `End them and
   quit`, `Cancel`, and `Remember this choice`.

2. Press `Escape`.

   Result: The modal closes, the window stays open, and the terminal program
   stays alive.

### 6.3 KR-3 — Hide notice, hidden terminal query answer, and wake on second start

1. Click the window close button again and press `Enter`.

   Result: The main window hides, the Horizon process stays alive, and one
   desktop notice states `Horizon keeps running. Start Horizon again to show
   its window, and choose Quit Horizon in its menu to end it.`

2. Send a cursor-position query (`ESC [ 6 n`) from a program in the hidden
   terminal panel.

   Result: Horizon answers the terminal query within 250 ms while the window
   stays hidden.

3. Start `horizon` a second time with the same `HORIZON_HOME`.

   Result: The second process prints `Horizon shows its window.` and exits with
   code `0`. The main window shows and takes focus with the terminal panel
   intact.

4. Hide the main window a second time in the same Horizon run.

   Result: The main window hides and sends no second keep-running hide notice.

### 6.4 KR-4 — Remember choice and Settings values

1. Wake the window, click the window close button, select `Remember this
   choice`, and click `Keep running in the background`. Wake the window again
   and open Settings.

   Result: `When the window is closed` shows `Keep Horizon running`, and later
   window closes hide without a modal.

2. Select `Quit Horizon`, click `Save`, and close the main window while a
   terminal program runs.

   Result: Horizon exits at once with no modal.

### 6.5 KR-5 — Menu Quit Horizon

1. Start Horizon with an active terminal panel, open `Menu`, and click `Quit
   Horizon`.

   Result: The modal shows `End 1 program and quit?`, red `Quit`, and plain
   `Cancel`. `Enter` does not quit; `Quit` stops Horizon.

### 6.6 KR-6 — Window without a confirmed session lease

1. Start Horizon with `--ephemeral` and an active terminal panel, then open
   Settings.

   Result: `Keep Horizon running` is disabled with the note that a new start
   cannot show this window again. The stored setting value does not change.

2. Click the window close button while the terminal program runs.

   Result: The `Close Horizon?` modal shows only `End them and quit` and
   `Cancel`, and `Enter` does not quit.

### 6.7 KR-7 — Close all panels modal

1. Open the context menu of a workspace with panels in the sidebar and click
   `Close All Panels`.

   Result: An over-window modal asks `Close N panels in <name>?`. `Escape`
   keeps every panel open; `Close all panels` closes them.

## 7. Pass criteria

- Every task from 6.1 through 6.7 produces its stated result.
- The first hide of a run sends one hide notice, and a second hide of the same
  run sends none.
- Hidden terminal panels receive answers to terminal queries without a visible
  frame.
- Windows without a confirmed session lease on disk never hide.

## 8. Cleanup

1. Quit the test Horizon process and stop the isolated desktop processes.

   Result: All test processes exit and the session lease file is removed.

## 9. Record of results

Record test evidence in the pull request body, or write a report in
`docs/testing/reports/` when the run must be kept.
