---
procedure: layout-switch-frame-budget
feature: Terminal resize budget for each frame during a layout switch
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Layout switch with full scrollback

## 1. Purpose

Check that a layout switch in a workspace with many full terminals does not
put the resize of all terminals into one frame. A terminal grid resize that
changes the column count reflows the full scrollback. Each frame now resizes
terminals until it has used about 8 ms. The other terminals keep their grid,
drawn scaled into the new panel body, and resize in a later frame.

## 2. Applicability

Use a release build. Debug builds reflow much more slowly and give
different frame times. The [isolated desktop
fixture](../../../scripts/device-smoke/README.md) or another private X11
display is necessary for native input.

## 3. Safety

> **CAUTION:** USE THE PRIVATE TEST DISPLAY. Native input on the normal desktop
> can type into the developer's terminals.

## 4. Equipment and preconditions

- A release build of the candidate and a release build of the base commit.
- A private display of at least 2400 × 1400 pixels, `xdotool` and an image
  capture tool.
- A session file with one workspace of 16 command panels. Each panel runs a
  script that prints 30,000 colored lines and then starts an interactive shell.
  The panel history then holds its maximum of 24,000 lines.

## 5. Setup

1. Start the base build with `--ephemeral --profile-ui --config <session>`
   on the private display, with a private `HOME`. Set the window to
   2400 × 1400 pixels.

   Result: The 16 panels show the end of their output, and each history meter
   shows `24k/24k`.

2. Wait until the output stops.

   Result: The frame rate reading after the tagline is stable.

## 6. Tasks

### LAYOUT-01 — Base build

1. Click **Rows**, **Cols**, **Grid**, **Rows** and **Cols** in the workspace
   toolbar. Wait 6 seconds after each click.

2. Read the `slow_ui` lines that each click added to the capture under
   `$HOME/.horizon/diagnostics/ui/run-*.log`.

   Result: Each click that changes the column count of visible panels gives
   one long frame. Record the `ui_us` of that frame for each click.

### LAYOUT-02 — Candidate

1. Close the base build. Start the candidate with the same session, display,
   window size and private `HOME` layout. Do steps 1 and 2 of `LAYOUT-01`.

   Result: No frame resizes more than one terminal with a full history. Each
   click gives one long frame for each visible panel that reflows, and each of
   these frames is shorter than the single frame of the base build for the
   same click.

2. Look at the panels during a click on **Cols**.

   Result: For a short time, a panel that waits for its resize shows its old
   lines scaled into the new body. Then it shows the lines reflowed to the new
   width. No panel stays scaled after the clicks stop.

### LAYOUT-03 — Workspace with short histories

1. Start the candidate with a session of 16 shell panels that hold no output.
   Click **Rows**, then **Grid**.

   Result: All panels resize in the frame of the click. No panel shows a
   scaled grid.

## 7. Pass criteria

- `LAYOUT-02` gives no frame that contains the reflow of two full terminals.
- After each click, all panels reach the grid size of their new body.
- `LAYOUT-03` resizes all short terminals in one frame.

## 8. Cleanup

1. Close the window of each build and stop the private display.

   Result: No candidate process remains.

## 9. Record of results

Report the task IDs, the two builds, the `ui_us` values for each click and
pass or fail in the pull request. A single reflow of a full terminal stays on
the UI thread; record its time as the longest candidate frame.
