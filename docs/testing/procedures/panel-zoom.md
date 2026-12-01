---
procedure: panel-zoom
feature: Panel content zoom and gesture priority for Browser and Device panels
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Panel zoom test procedure

## 1. Purpose

This procedure makes sure that a Browser panel reflows its CSS viewport from
**25%** to **400%** and shows **Fit** when pinned. It also makes sure that a
Device panel scales its desktop image from **Fit** and from **25%** to **400%**.
Zoom gestures over panel bodies must keep the board zoom steady.

## 2. Applicability

- Candidate: each candidate that changes `crates/horizon-ui/src/panel_zoom.rs`,
  Browser panel zoom, Device panel zoom or zoom gesture priority.
- Platforms: Linux and macOS, on an isolated desktop.
- This procedure does not test:
  - Paid remote devices or remote SSH tunnels.

## 3. Safety

> **CAUTION:** POINT TEST PANELS ONLY AT LOOPBACK SERVERS OF THIS RUN.
> Never connect a test Browser or Device panel to the desktop of a person or to an external private site.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop with a private home and a state path that this task owns.
- A local browser binary (`chromium` or `google-chrome`) and Python 3 for a
  loopback HTTP page.
- On Linux, `Xvfb`, `openbox`, `xterm`, `x11vnc` and `xdotool`, or the
  [fixture](../../../scripts/device-smoke/README.md).
- On macOS, a dedicated isolated desktop with a loopback VNC server and a
  trackpad or mouse.

## 5. Setup

1. Freeze the candidate in a task-owned directory.

   Result: The directory holds the frozen candidate and `SHA256SUMS`.

2. Start a loopback HTTP server on `127.0.0.1:<http-port>` that serves a
   synthetic page with a live `innerWidth x innerHeight` label.

   Result: The loopback HTTP server responds on `127.0.0.1:<http-port>` with
   synthetic test content only.

3. Start a private source display with a synthetic `1280x800` desktop and a
   loopback VNC server on `127.0.0.1:<vnc-port>`.

   Result: The loopback VNC server listens on `127.0.0.1:<vnc-port>` and shows
   only synthetic test content.

4. Start the frozen candidate on the isolated desktop with `--ephemeral`, a
   Browser panel on `http://127.0.0.1:<http-port>`, a Device panel and a Shell panel.

   Result: The candidate window opens on the isolated desktop and shows the
   Browser, Device and Shell panels.

5. Compare the SHA-256 of the candidate child process executable with
   `SHA256SUMS`.

   Result: The process runs the frozen candidate.

6. If the Device panel shows **Stopped**, click **Reconnect**.

   Result: The Device panel shows **Connected** and displays the synthetic
   desktop image.

## 6. Tasks

### 6.1 UNIT — Automated unit checks

1. Run the panel zoom unit tests:

   ```sh
   cargo test -p horizon-ui --bin horizon -- panel_zoom
   ```

   Result: All `panel_zoom` tests pass.

2. Run the Browser and Device widget and priority tests:

   ```sh
   cargo test -p horizon-ui --bin horizon -- browser_widget
   cargo test -p horizon-ui --bin horizon -- device_widget
   cargo test -p horizon-ui --bin horizon -- device_tests
   ```

   Result: All `browser_widget`, `device_widget` and `device_tests` cases pass.

### 6.2 Z01 — Device zoom selector stops and Fit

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

### 6.3 Z02 — Device gesture zoom, pointer anchor and local pan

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

### 6.4 Z03 — Browser zoom selector and gesture reflow

1. Examine the zoom selector and page viewport readout in the Browser panel at
   **100%**.

   Result: The zoom selector shows **100%**, and the page reports CSS dimensions
   equal to the panel body size.

2. Select **200%** in the zoom selector of the Browser panel.

   Result: The zoom selector shows **200%**. The page reports half the previous
   CSS width and height, and its layout reflows inside the panel body.

3. Move the pointer over the Browser panel body.

   Result: The pointer rests inside the Browser panel body.

4. Zoom over the body with **Ctrl**+wheel on Linux, **Command**+wheel on macOS,
   or a two-finger trackpad pinch.

   Result: The zoom selector updates to the applied percentage, the page reflows
   to the scaled CSS viewport, and the board zoom stays unchanged.

5. Select **100%** in the zoom selector of the Browser panel.

   Result: The Browser panel returns to **100%** and restores the unscaled CSS
   viewport dimensions.

### 6.5 Z04 — Shared `browser_zoom` and pinned Fit state

1. Select **200%** in the zoom selector of the Browser panel.

   Result: The zoom selector shows **200%**, and the page reports half of the
   unscaled CSS width and height.

2. Call `browser_zoom` on that Browser panel with `percent: 200`.

   Result: `applied_percent` is `200`, and `css_viewport` keeps the same half
   size instead of a quarter size.

3. Call `browser_zoom` on that Browser panel with `percent: 150`.

   Result: The zoom selector in the toolbar changes to **150%**.

4. Pin the Browser panel to `390x844` with `browser_resize`.

   Result: `browser_resize` reports `applied` as `260x563` at `zoom_percent: 150`,
   and the zoom selector changes to a disabled **Fit** button.

5. Clear the viewport pin with `browser_resize` and `reset: true`.

   Result: The zoom selector becomes active again at **150%**, and the page
   returns to the zoomed CSS dimensions of the panel body.

### 6.6 Z05 — Board, titlebar and dialog isolation

1. Send a zoom gesture over the titlebar of the Browser or Device panel.

   Result: The board zooms, and the zoom selector of the panel keeps its
   previous percentage.

2. Send a zoom gesture over an empty area of the board.

   Result: The board zooms around the pointer.

3. Open **Quick Nav** in the candidate window.

   Result: **Quick Nav** opens.

4. Send a zoom gesture over the Browser or Device panel.

   Result: Neither the panel nor the board changes its zoom.

5. Press **Escape**.

   Result: **Quick Nav** closes.

### 6.7 Z06 — Retained Device frame after disconnect

1. Stop the loopback VNC server of step 3 in section 5.

   Result: The Device panel shows **Disconnected** and keeps the last desktop
   image on screen.

2. Select **Fit** in the zoom selector.

   Result: The retained desktop image fits inside the panel body.

3. Select **150%** in the zoom selector.

   Result: The retained desktop image scales to **150%** immediately.

## 7. Pass criteria

- All commands in task 6.1 exit with code `0`.
- In tasks 6.2 and 6.3, Device panel **Fit**, **100%**, **200%** and zoom
  gestures scale the image locally. The source desktop size stays `1280x800`.
- In task 6.4, Browser panel **100%**, **200%** and zoom gestures reflow the CSS
  viewport while the board zoom stays unchanged.
- In task 6.5, `browser_zoom` and the toolbar selector control the same zoom
  without double division, and `browser_resize` shows and clears disabled **Fit**.
- In task 6.6, titlebar or empty-board gestures zoom the board, and an open
  dialog blocks both panel zoom and board zoom.
- In task 6.7, the zoom selector rescales the retained Device frame while
  disconnected.

## 8. Cleanup

1. Close the candidate window normally.

   Result: The candidate process exits cleanly.

2. Stop the loopback HTTP server, private display and loopback VNC processes of
   this run.

   Result: No test HTTP, Xvfb or VNC process from this run remains.

> **CAUTION:** REMOVE ONLY THE STATE PATH AND THE FROZEN CANDIDATE OF THIS TASK.
> If you remove another path, another run loses its state.

3. Remove the state path and the frozen candidate directory of this run.

   Result: Both temporary directories are gone.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
