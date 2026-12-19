---
procedure: terminal-input-marks
feature: terminal input-line marks
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Terminal input-line marks test procedure

## 1. Purpose

This procedure proves that a local terminal panel marks submitted input lines,
jumps between them with keyboard chords, highlights the target row and shows
marks on the vertical scrollbar.

## 2. Applicability

- Candidate: a Horizon build with terminal input-line marks.
- Platforms: Linux (X11 and Wayland) and macOS. On macOS, use the Control key
  for the jump chords, as on Linux. The Command key does not do a jump.
- This procedure does not test: mirror panels, browser panels or device panels.

## 3. Equipment and preconditions

- A task-owned isolated desktop with a candidate window.
- A shell and the program `less` on the test computer.

## 4. Setup

1. Start the candidate in the isolated desktop.

   Result: the candidate window opens.

2. Open a local Shell panel and put the panel in focus.

   Result: the shell prompt shows and the vertical scrollbar has no marks.

## 5. Tasks

### 5.1 T1 — Jump between commands in a plain shell

1. Run `echo CMD-ONE && seq 1 40`.

   Result: the terminal scrolls and one mark appears on the vertical scrollbar.

2. Run `echo CMD-TWO && seq 1 40`.

   Result: a second mark appears below the first mark on the vertical scrollbar.

3. Run `echo CMD-THREE && seq 1 40`.

   Result: a third mark appears near the bottom of the vertical scrollbar.

4. Press `Ctrl+Shift+PageUp`.

   Result: the terminal scrolls to `echo CMD-THREE` and shows a highlight band
   that fades on that row.

5. Press `Ctrl+Shift+PageUp` two more times.

   Result: the terminal jumps to `echo CMD-TWO` and then to `echo CMD-ONE`.

6. Press `Ctrl+Shift+PageUp` one more time.

   Result: the terminal stays on `echo CMD-ONE`.

7. Press `Ctrl+Shift+PageDown` three times.

   Result: the terminal jumps to `echo CMD-TWO`, then `echo CMD-THREE`, then the
   bottom of the scrollback.

### 5.2 T2 — No marks yet

1. Open a new local Shell panel and put the panel in focus.

   Result: the prompt shows with no scrollbar marks.

2. Press `Ctrl+Shift+PageUp` and then `Ctrl+Shift+PageDown`.

   Result: the panel does not scroll and shows no highlight.

### 5.3 T3 — Small scrollback trims old marks

1. Open a Shell panel with a small scrollback limit, for example 50 lines.

2. Run `echo OLD-MARK`.

   Result: one mark appears on the scrollbar.

3. Run `seq 1 80` and then run `echo NEW-MARK`.

   Result: `OLD-MARK` scrolls out of history.

4. Press `Ctrl+Shift+PageUp` two times.

   Result: the terminal jumps to `NEW-MARK` and does not jump to `OLD-MARK`.

### 5.4 T4 — Resize narrower and wider

1. Run a long command line that wraps when the panel is narrow, then run
   `seq 1 30`.

2. Drag the panel edge to make the panel narrower.

   Result: the long command wraps across multiple rows.

3. Press `Ctrl+Shift+PageUp`.

   Result: the terminal highlights the first row of the wrapped command.

4. Drag the panel edge to make the panel wider than before.

   Result: the command returns to one row.

5. Press `Ctrl+Shift+PageUp`.

   Result: the terminal highlights that command row.

### 5.5 T5 — Full-screen program

1. In a Shell panel that already has marks, run `less /etc/services`.

   Result: the alternate screen opens and the scrollbar marks disappear.

2. Press Enter and press `Ctrl+Shift+PageUp`.

   Result: no mark is added and the jump chord does not scroll.

3. Press `q` to leave `less`.

   Result: the earlier marks appear on the scrollbar again.

4. Run `less /etc/services`, drag the panel edge to resize it, then press `q`.

   Result: the earlier marks are gone because the resize ran inside the
   alternate screen.

### 5.6 T6 — Restart does not keep marks

1. Run `echo BEFORE-RESTART && seq 1 30`.

   Result: one mark appears on the scrollbar.

2. Close and start the candidate again with the same saved session.

   Result: the scrollbar has no marks and `Ctrl+Shift+PageUp` does nothing.

### 5.7 T7 — Visual regression without marks

1. Open a new local Shell panel and run `seq 1 80` from a script or paste with no
   Enter submit, or inspect a fresh panel before any submitted command.

   Result: the vertical scrollbar looks identical to the baseline with no extra
   marks.

### 5.8 T8 — `clear` in a panel with no history

1. Open a new local Shell panel. Run `echo FIRST` and then `echo SECOND`.

   Result: all lines fit on the screen and the scrollbar shows two marks.

2. Run `clear`.

   Result: the screen is empty and the scrollbar shows no marks.

3. Press `Ctrl+Shift+PageUp`.

   Result: the panel does not scroll and shows no highlight.

4. Run `echo THIRD` and press `Ctrl+Shift+PageUp`.

   Result: the scrollbar shows one mark and the highlight is on the `echo THIRD`
   line.

## 6. Pass criteria

- `Ctrl+Shift+PageUp` and `Ctrl+Shift+PageDown` jump between submitted lines and
  return to the bottom.
- Each jump paints a highlight band that fades on the target row.
- Scrollbar marks match mark positions and disappear when no marks exist.
- Resize narrower and wider keeps marks on the first row of each logical line.
- Alternate screen hides marks, ignores Enter and clears marks on resize.
- Restart clears marks.
- `clear` in a panel with no history removes all marks.

## 7. Cleanup

1. Close the test panels and stop the candidate.

   Result: the candidate process stops.

2. Remove the isolated desktop state path.

   Result: the state path is gone.

## 8. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
