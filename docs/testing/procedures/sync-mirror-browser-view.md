---
procedure: sync-mirror-browser-view
feature: View menu of a mirrored browser panel on an away desktop
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Mirrored browser view menu test procedure

## 1. Purpose

This procedure proves that the toolbar of a mirrored browser panel on an away
desktop changes the browser engine of the home panel and the picture quality
of the mirror (`SYNC-92`). It also proves that the toolbar shows each control
in words or with a painted mark.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-92` on the away device and
  `SYNC-90` and `SYNC-91` on the home. `horizon home run` has the hub in the
  same process.
- Platforms: Linux. The menu is the same on macOS.
- This procedure does not test: the engine choice for a new browser panel, the
  home side of `SetBrowserEngineAction` (see
  [`sync-board-actions`](sync-board-actions.md)), and mirrored device panels.

## 3. Safety

The test home and the away device use private `HORIZON_HOME` folders and a
loopback port. They do not touch the Horizon home of the person. Do the tasks
on an isolated desktop, for example
[the isolated desktop fixture](../../../scripts/device-smoke/README.md) or a
rented Linux machine with Xvfb. Use only the fixture page of this repository
in the browser panel.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- An X11 display for the away window, a window manager, and `xdotool`.
- Chromium or Chrome, Firefox and `geckodriver` on the computer of the home.
- No other process on the ports `18797` and `18731`.

## 5. Setup

1. In the repository root, start a page server:

   ```sh
   python3 -m http.server 18731 --bind 127.0.0.1 --directory docs/testing/fixtures &
   SERVER_PID=$!
   ```

   Result: `http://127.0.0.1:18731/browser-keyboard.html` returns a page.

2. Make two private folders. Give the home one workspace with one browser
   panel that shows the fixture page:

   ```sh
   export T="$(mktemp -d)"
   mkdir -p -m 700 "$T/home" "$T/away"
   cat > "$T/home/config.yaml" <<'YAML'
   version: 11
   workspaces:
     - name: Web
       terminals:
         - name: Docs
           kind: browser
           command: http://127.0.0.1:18731/browser-keyboard.html
   YAML
   ```

   If Chromium cannot use its sandbox on the test computer, for example in a
   container, add `browser:` with `extra_args: ["--no-sandbox"]` to this file.
   If Firefox or `geckodriver` is not on `PATH`, add `firefox_command` and
   `geckodriver_command` below `browser:`.

   Result: The file `$T/home/config.yaml` exists.

3. Start a headless home and pair the away folder. The home and the away
   device are on one computer, so give each a different node name:

   ```sh
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" SHELL=/bin/bash \
     "$CANDIDATE" --config "$T/home/config.yaml" home run --port 18797 > "$T/home.log" 2>&1 &
   HOME_PID=$!
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" "$CANDIDATE" home code
   HORIZON_SYNC_NODE_ID=demo-away HORIZON_HOME="$T/away" \
     "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-test
   ```

   Result: The join command prints `Paired away-test with demo-home (Full
   access).` Without the two node names, the away device shows the home with
   0 workspaces and cannot show its board.

4. Start the away window on the isolated display:

   ```sh
   HORIZON_SYNC_NODE_ID=demo-away HORIZON_HOME="$T/away" "$CANDIDATE" > "$T/away.log" 2>&1 &
   ```

   Result: The away window opens with the local board. The board switch in
   the top bar shows `Local` and `demo-home`.

5. Click the board switch and click the row `demo-home`. Push Escape. Click
   the workspace `Web` in the sidebar.

   Result: The canvas shows the workspace `Web` with the panel `Docs`. The
   panel shows the fixture page. Its title bar shows the badge `On demo-home`.

6. Pull the resize handle in the lower right corner of the panel until the
   panel is at least 900 px wide.

   Result: The text of the fixture page is easy to read.

## 6. Tasks

### 6.1 VIEW-01 — Toolbar of a mirrored browser panel

1. Look at the toolbar of the mirrored browser panel.

   Result: The toolbar shows, from the left: Back, Forward, Reload, Copy
   screenshot, one button with the text `Chromium · Balanced` and a down
   triangle, and the address field. Reload shows a ring with an arrow head,
   not an empty box. The toolbar does not show a record button or `Fit`.

2. Hold the pointer on each button.

   Result: Each button shows a tooltip that names its function.

3. Open a local browser panel on the board of this device, if the device has
   a browser.

   Result: The local panel shows the same Reload mark. It keeps its record
   button, its engine picker and its zoom picker. It has no view menu button.

### 6.2 VIEW-02 — Change the browser engine

1. Click the `Chromium · Balanced` button.

   Result: A menu opens with the sections **BROWSER ENGINE** and **PICTURE
   QUALITY**. The engine section shows the buttons `Chromium` and `Firefox`.
   `Chromium` is selected. A hint below the buttons says that a switch reopens
   the page in the other browser on the home.

2. Click `Firefox`.

   Result: During the wait, the toolbar button and the menu show `Switching to
   Firefox…` and the engine buttons are disabled. On a fast home the wait is
   shorter than 1 second. Then the toolbar button shows `Firefox · Balanced`,
   `Firefox` is selected in the menu, and the panel shows the fixture page
   again.

3. On the home, examine the engine of the panel, for example with
   `pgrep -fa firefox`.

   Result: A Firefox process of the home shows the page.

4. Click `Chromium` in the menu.

   Result: The panel changes back to Chromium in the same way.

### 6.3 VIEW-03 — A read-only device and the refusal paths

1. Stop the away window. Make a second away folder and pair it with the
   **View & approve** role:

   ```sh
   mkdir -p -m 700 "$T/away2"
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" "$CANDIDATE" home code --view-and-approve
   HORIZON_SYNC_NODE_ID=demo-away HORIZON_HOME="$T/away2" \
     "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-view
   HORIZON_SYNC_NODE_ID=demo-away HORIZON_HOME="$T/away2" "$CANDIDATE" > "$T/away2.log" 2>&1 &
   ```

   Show the board of `demo-home` as in Setup step 5 and open the menu of the
   mirrored browser panel.

   Result: The engine buttons are disabled. The hint says that the device has
   read-only access, so it cannot change the engine.

2. Click `Sharp`.

   Result: `Sharp` is selected. The **PICTURE QUALITY** buttons work for this
   role. Stop this window and start the first away window again.

3. Run the tests of the refusal paths:

   ```sh
   cargo test -p horizon-ui --bins -- mirror_engine mirror_menu
   ```

   Result: All tests pass. They include a refusal of the home with its detail
   in the menu, an engine that the home did not publish, a home that published
   one engine only, and a home that published no engine. A Linux or macOS home
   publishes Chromium and Firefox, so these cases have no manual task.

### 6.4 VIEW-04 — Change the picture quality

1. Open the menu of the mirrored browser panel and click `Data saver`.

   Result: `Data saver` is selected. The toolbar button shows `Chromium · Data
   saver`. A hint says that this preset uses the least data.

2. Close the menu with Escape. Click the text field `Name` of the fixture
   page and type `demo text`.

   Result: The picture shows the text. The letters of the page have visible
   JPEG marks around them: the picture is less sharp than before.

3. Open the menu and click `Sharp`.

   Result: The toolbar button shows `Chromium · Sharp`. In less than 2 seconds
   the picture is sharp, without a change of the page.

4. Close the menu with a click outside it. Click a different panel and look
   at the mirrored browser panel.

   Result: The button still shows `Sharp`. The choice stays for the panel.

5. Stop the away window and start it again.

   Result: The button shows `Balanced`. The choice is not stored.

## 7. Pass criteria

- VIEW-01 through VIEW-04 give the results above.
- `cargo test -p horizon-core --lib -- mirror_quality sync_mirror` passes.
- `cargo test -p horizon-ui --bins -- mirror_engine mirror_menu browser_widget::chrome`
  passes.

## 8. Cleanup

1. Stop the away window with its close button.

   Result: The away process exits.

2. Stop the home, stop the page server and delete the private folders:

   ```sh
   kill "$HOME_PID" "$SERVER_PID"
   rm -rf "$T"
   ```

   Result: No process uses the ports `18797` and `18731`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
