---
procedure: panel-zoom
feature: Panel content zoom and gesture priority for Device panels
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Panel zoom test procedure

## 1. Purpose

This procedure makes sure that a Device panel scales its desktop image from
**Fit** and from **25%** to **400%**. It also makes sure that a zoom gesture
over the panel body leaves the board zoom unchanged, and that the remote desktop
resolution does not change.

## 2. Applicability

- Candidate: each candidate that changes `crates/horizon-ui/src/panel_zoom.rs`,
  Device panel zoom or zoom gesture priority.
- Platforms: Linux and macOS, on an isolated desktop.
- This procedure does not test:
  - Browser page zoom through the `browser_zoom` MCP tool.
  - Paid remote devices or remote SSH tunnels.

## 3. Safety

> **CAUTION:** POINT A DEVICE PANEL ONLY AT A LOOPBACK VNC SERVER OF THIS RUN.
> Never connect a test viewer to the desktop of a person or to another machine.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop with a private home and a state path that this task owns.
- On Linux, `Xvfb`, `openbox`, `xterm`, `x11vnc` and `xdotool`, or the
  [fixture](../../../scripts/device-smoke/README.md).
- On macOS, a dedicated isolated desktop with a loopback VNC server and a
  trackpad or mouse.

## 5. Setup

1. Freeze the candidate in a task-owned directory.

   Result: The directory holds the frozen candidate and `SHA256SUMS`.

2. Start a private source display with a synthetic `1280x800` desktop and a
   loopback VNC server on `127.0.0.1:<port>`.

   Result: The loopback VNC server listens on `127.0.0.1:<port>` and shows only
   synthetic test content.

3. Start the frozen candidate on the isolated desktop with `--ephemeral`, a
   Device panel (`--device-address 127.0.0.1:<port>`) and a Shell panel.

   Result: The candidate window opens on the isolated desktop and shows the
   Device panel and the Shell panel.

4. Compare the SHA-256 of the candidate child process executable with
   `SHA256SUMS`.

   Result: The process runs the frozen candidate.

5. If the Device panel shows **Stopped**, click **Reconnect**.

   Result: The Device panel shows **Connected** and displays the synthetic
   desktop image.

## 6. Tasks

### 6.1 UNIT — Automated unit checks

1. Run the panel zoom unit tests:

   ```sh
   cargo test -p horizon-ui --bin horizon -- panel_zoom
   ```

   Result: All `panel_zoom` tests pass.

2. Run the Device panel widget and priority tests:

   ```sh
   cargo test -p horizon-ui --bin horizon -- device_widget
   cargo test -p horizon-ui --bin horizon -- device_tests
   ```

   Result: All `device_widget` and `device_tests` cases pass.

### 6.2 Z01 — Zoom selector stops and Fit

1. Click **View controls** in the Device panel.

   Result: The panel shows the `Desktop` and `Image` pixel dimensions.

2. Select **100%** in the zoom selector of the Device panel.

   Result: The zoom selector shows **100%**. One prepared image pixel maps to
   one UI point, and scrollbars appear when the image exceeds the panel body.

3. Select **200%** in the zoom selector.

   Result: The zoom selector shows **200%**, and the desktop image grows inside
   the panel body. The `Desktop` and `Image` dimensions do not change.

4. Select **Fit** in the zoom selector.

   Result: The zoom selector shows **Fit**, and the full desktop image fits
   inside the panel body again.

### 6.3 Z02 — Gesture zoom, pointer anchor and local pan

1. Move the pointer over a distinct mark in the Device panel image.

   Result: The pointer rests inside the Device panel body.

2. Zoom in over the image with **Ctrl**+wheel on Linux, **Command**+wheel on
   macOS, or a two-finger trackpad pinch.

   Result: The zoom selector shows an increased percentage, the mark under the
   pointer stays aligned, and the board zoom does not change.

3. While **Interact** is off, turn the plain mouse wheel over the zoomed image.

   Result: The zoomed desktop image scrolls inside the panel body, and the board
   does not pan.

4. Examine the geometry of the private source VNC display.

   Result: The source desktop resolution is still `1280x800`.

### 6.4 Z03 — Board, titlebar and dialog isolation

1. Send a zoom gesture over the titlebar of the Device panel.

   Result: The board zooms, and the zoom selector of the Device panel keeps its
   previous percentage.

2. Send a zoom gesture over an empty area of the board.

   Result: The board zooms around the pointer.

3. Open **Quick Nav** in the candidate window.

   Result: **Quick Nav** opens.

4. Send a zoom gesture over the Device panel.

   Result: Neither the Device panel nor the board changes its zoom.

5. Press **Escape**.

   Result: **Quick Nav** closes.

### 6.5 Z04 — Retained frame after disconnect

1. Stop the loopback VNC server of step 2 in section 5.

   Result: The Device panel shows **Disconnected** and keeps the last desktop
   image on screen.

2. Select **Fit** in the zoom selector.

   Result: The retained desktop image fits inside the panel body.

3. Select **150%** in the zoom selector.

   Result: The retained desktop image scales to **150%** immediately.

## 7. Pass criteria

- All commands in task 6.1 exit with code `0`.
- In task 6.2, **Fit**, **100%** and **200%** scale the presented image. The
  source desktop resolution does not change.
- In task 6.3, a zoom gesture over the Device panel body changes only that
  panel's zoom and keeps the anchor pixel stable. Plain wheel scrolls the zoomed
  image when **Interact** is off.
- In task 6.4, zoom gestures over the titlebar or empty board zoom the board,
  and an open dialog blocks both panel zoom and board zoom.
- In task 6.5, the zoom selector rescales the retained frame while disconnected.

## 8. Cleanup

1. Close the candidate window normally.

   Result: The candidate process exits cleanly.

2. Stop the private display and loopback VNC processes that this run started.

   Result: No test Xvfb or VNC process from this run remains.

> **CAUTION:** REMOVE ONLY THE STATE PATH AND THE FROZEN CANDIDATE OF THIS TASK.
> If you remove another path, another run loses its state.

3. Remove the state path and the frozen candidate directory of this run.

   Result: Both temporary directories are gone.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
