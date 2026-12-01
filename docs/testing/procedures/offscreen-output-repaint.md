---
procedure: offscreen-output-repaint
feature: Repaint rate for terminal and browser output
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Repaint rate for terminal and browser output test procedure

## 1. Purpose

This procedure proves that output from a terminal or browser panel that is not
on the screen does not keep the window at the output frame rate. It also proves
that the panel shows its latest content when it comes back into view, and that
browser panels in fullscreen or in a detached workspace window continue
repainting at the output rate.

## 2. Applicability

- Use a Horizon candidate that contains this change. Use the `profiling`
  build profile for CPU values.
- Platforms: Linux, with the local device fixture.
- This procedure tests terminal panels (Section 6) and browser panels across
  root on-screen, off-screen, back-in-view, fullscreen, and detached workspace
  windows (Section 7). It does not test external VNC device viewers.

## 3. Safety

> **CAUTION: USE ONLY THE ISOLATED DESKTOP.** A drag on the developer desktop can move a real panel.

## 4. Equipment and preconditions

- A frozen Horizon candidate and its SHA-256.
- The local isolated desktop fixture with `--native-view`. Read
  [the fixture guide](../../../scripts/device-smoke/README.md).
- An external VNC viewer and `xdotool` scoped to the fixture display.

## 5. Setup

1. Build the candidate.

   ```sh
   cargo build --profile profiling --features trace-profiling
   ```

   Result: The build completes without errors.

2. Copy `target/profiling/horizon` to a new directory. Record its SHA-256.

   Result: The directory contains the frozen binary and `SHA256SUMS`.

3. Start the fixture with the frozen candidate and `--native-view`.

   Result: The fixture prints a loopback VNC address.

4. Connect an external VNC viewer to that address.

   Result: The viewer shows the isolated Horizon window with two terminal
   panels and the FPS meter in the top bar.

5. Find the process ID of the Horizon child in the fixture process tree.
   Compare `sha256sum /proc/<pid>/exe` with `SHA256SUMS`.

   Result: The two values are the same.

6. Close the `Live render heartbeat` panel.

   Result: Only the `Device input test` panel stays on the canvas.

## 6. Tasks

### 6.1 ON — Output from a panel on the screen

1. Type this command in the `Device input test` panel. Then push Enter.

   ```sh
   i=0; while :; do i=$((i+1)); echo "agent output line $i"; sleep 0.01; done
   ```

   Result: The panel shows new lines continuously. After 10 seconds, the FPS
   meter shows a value of more than 10.

2. Measure the CPU time of the Horizon child for 10 seconds.

   ```sh
   a=$(awk '{print $14+$15}' /proc/<pid>/stat); sleep 10
   b=$(awk '{print $14+$15}' /proc/<pid>/stat)
   echo $(( (b - a) * 100 / (10 * $(getconf CLK_TCK)) ))
   ```

   Result: The command prints the CPU percent. Record it as ON.

### 6.2 OFF — Output from a panel that is not on the screen

1. Drag the empty canvas to the right until the `Device input test` panel is
   fully out of view.

   Result: The canvas does not show the `Device input test` panel. The command
   continues to write output.

2. Wait 10 seconds.

   Result: The FPS meter shows 0 or a value of less than 5.

3. Measure the CPU time of the Horizon child for 10 seconds, as in step 6.1.2.

   Result: The value is less than half of ON. Record it as OFF.

### 6.3 BACK — Latest output after the panel comes back

1. Drag the canvas to the left until the `Device input test` panel is fully in
   view.

   Result: The panel shows a line number that is larger than the numbers
   before the drag. The panel does not show old content first.

2. Wait 10 seconds.

   Result: The panel continues to show new lines. The FPS meter shows a value
   of more than 10 again. The meter shows an average, so it increases slowly.

## 7. Browser lane — Streaming browser repaint gating

Run these tasks in the same isolated fixture (after stopping the terminal loop
or closing the terminal panel so only the browser panel generates activity).

### 7.1 ON-BROWSER — Streaming browser on the root canvas

1. Open a new **Browser** panel in the workspace and navigate it to a synthetic
   local animated page (for example a `data:text/html` page with a
   `requestAnimationFrame` counter that draws an incrementing frame number on a
   `<canvas>`).

   Result: The browser panel displays a continuously incrementing counter.
   After 10 seconds, the FPS meter shows a value of more than 10.

2. Measure the CPU time of the Horizon child for 10 seconds, as in step 6.1.2.

   Result: Record the Horizon UI CPU percent as `ON-BROWSER`.

### 7.2 OFF-BROWSER — Streaming browser panned off-screen

1. Drag the empty canvas until the browser panel is completely outside the
   viewport.

   Result: The canvas no longer shows the browser panel while the page
   continues animating.

2. Wait 10 seconds.

   Result: The FPS meter drops to 0 or less than 5.

3. Measure the CPU time of the Horizon child for 10 seconds, as in step 6.1.2.

   Result: The Horizon UI CPU percent drops below half of `ON-BROWSER`. Record
   it as `OFF-BROWSER`.

### 7.3 BACK-BROWSER — Latest frame after panning back

1. Drag the canvas back until the browser panel is fully in view.

   Result: The counter immediately reflects a frame number higher than before
   the pan (no stale frame stuck from before panning away).

2. Wait 10 seconds.

   Result: The counter continues updating smoothly and the FPS meter rises back
   above 10.

### 7.4 FULLSCREEN-BROWSER — Fullscreen browser stays live

1. Toggle the browser panel into fullscreen mode.

   Result: The browser fills the window and the animated counter continues
   updating continuously.

2. Wait 10 seconds and measure the FPS/CPU as in step 6.1.2.

   Result: The counter advances smoothly and the FPS meter stays above 10.

3. Exit fullscreen, open or focus a quiet terminal panel, and toggle that
   terminal panel into fullscreen mode so the browser is covered. Wait 10
   seconds and measure CPU.

   Result: The FPS meter drops to 0 or less than 5 and CPU drops back to
   `OFF-BROWSER` levels. Exit fullscreen when done.

### 7.5 DETACHED-BROWSER — Detached workspace window stays live

1. Detach the browser's workspace into its own OS window (via the sidebar
   workspace context menu) and keep that detached window visible while panning
   the root canvas away or switching a quiet root panel to fullscreen.

   Result: The detached window shows the browser panel with the animated
   counter updating continuously.

2. Wait 10 seconds and inspect the detached browser counter and FPS.

   Result: The browser continues repainting at the output rate without stalling.

## 8. Pass criteria

- 6.1 shows continuous terminal output and a frame rate of more than 10.
- 6.2 shows a frame rate of less than 5 and `OFF` is less than half of `ON`.
- 6.3 shows the latest terminal output immediately after the panel comes back.
- 7.1 shows continuous browser animation and a frame rate of more than 10.
- 7.2 shows a frame rate of less than 5 and `OFF-BROWSER` is less than half of
  `ON-BROWSER`.
- 7.3 shows the latest browser frame immediately after panning back into view.
- 7.4 keeps the browser animating in fullscreen and drops back to idle repaint
  when a quiet terminal panel covers it in fullscreen.
- 7.5 keeps a browser in a visible detached workspace window repainting at the
  output rate.

## 9. Cleanup

1. Close the VNC viewer.

   Result: The panel closes. The fixture continues to run.

2. Stop the fixture with Ctrl+C in its terminal.

   Result: The fixture stops Horizon, the output command and its other child
   processes. It removes its target file.

## 10. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
