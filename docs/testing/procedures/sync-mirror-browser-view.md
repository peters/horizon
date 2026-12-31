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
of the mirror (`SYNC-92`), shows a notice when the home cannot start the chosen
engine (`SYNC-111`), sets the size of the page on the home from the device
in use (`SYNC-96`), and shows the picture format (`H.264` or `JPEG` with its
reason) in the view menu (`SYNC-129`) while `horizon home devices` prints the
watched browser panels on the home (`SYNC-128`). It also proves that the
toolbar shows each control in words or with a painted mark.
[VIEW-11](#view-11) checks the return of a browser panel to an agent
on a local board and a mirrored board (`SYNC-160`).
[VIEW-12](#612-view-12--kind-of-the-focused-field) checks the kind of the focused
field that the home sends to an away device (`SYNC-237`).

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-92`, `SYNC-96`, `SYNC-111`,
  `SYNC-126`, `SYNC-127`, `SYNC-128`, and `SYNC-129` on the away device and
  `SYNC-90`, `SYNC-91`, and `SYNC-116` on the home. `horizon home run`
  has the hub in the same process.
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

   Result: A menu opens with the sections **BROWSER ENGINE**, **PAGE SIZE**
   and **PICTURE QUALITY**. The engine section shows the buttons `Chromium` and `Firefox`.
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

### 6.5 VIEW-05 — The device in use sets the page size

1. Click the mirrored browser panel `Docs`. Open its menu and look at the
   section **PAGE SIZE**.

   Result: The section shows the buttons `Fit this panel`, `Phone` and
   `Desktop`. `Fit this panel` is selected. The page fills the panel: it has
   no empty bands at its sides. The toolbar of the workspace does not hide a
   row of the menu.

2. Click `Phone`.

   Result: For a short time the section shows `Asking the home for 390 ×
   844…`. Then `Phone` is selected and the panel shows a narrow page in its
   center, with empty bands at the two sides.

3. Close the menu with Escape. Stop the away window with its close button and
   start it again as in Setup step 4. Show the board of `demo-home` and the
   workspace `Web` as in Setup step 5. Do not click the browser panel.

   Result: The panel shows the narrow page. One line below the toolbar says
   `Phone size (390 × 844), set on another device` and has the button `Fit
   this panel`. This window did not set the size, so it does not change it.

4. Open the menu of the panel.

   Result: The section **PAGE SIZE** shows the same sentence. No button of
   the section is selected.

5. Close the menu with Escape. Click the button `Fit this panel` in the line
   below the toolbar.

   Result: In less than 2 seconds the page fills the panel and the line goes
   away. In the menu, `Fit this panel` is selected.

6. Pull the resize handle of the panel to make the panel 200 px wider, and
   release it.

   Result: During the pull, the picture of the page is scaled. Less than 1
   second after the release, the page has the new width of the panel. The
   page changes its layout one time, not one time for each step of the pull.

7. In the menu, click `Desktop`. Then pull the resize handle until the panel
   is 600 px wide.

   Result: `Desktop` is selected. The page keeps its wide layout and the
   picture is smaller. The size of the panel does not change the page.

8. Click `Fit this panel` in the menu.

   Result: The page gets the layout for the width of the panel.

### 6.6 VIEW-06 — Two devices do not take the size from each other

1. Make a second away folder with the **Full access** role and start its
   window beside the first window:

   ```sh
   mkdir -p -m 700 "$T/away3"
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" "$CANDIDATE" home code
   HORIZON_SYNC_NODE_ID=demo-away2 HORIZON_HOME="$T/away3" \
     "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-second
   HORIZON_SYNC_NODE_ID=demo-away2 HORIZON_HOME="$T/away3" "$CANDIDATE" > "$T/away3.log" 2>&1 &
   ```

   Show the board of `demo-home` and the workspace `Web` in the second window
   as in Setup step 5.

   Result: The two windows show the same page.

2. In the second window, open the menu of the panel and click `Phone`.

   Result: The two windows show the narrow page. The first window shows the
   line `Phone size (390 × 844), set on another device`.

3. Do not touch the first window for 30 seconds. Look at the two windows.

   Result: The page stays narrow in the two windows. The first window does
   not take the size back.

4. Click in the page of the first window.

   Result: The page fills the panel of the first window. The second window
   shows the same wide page in a narrow picture and, when that picture does
   not fit its panel, a line that names the size from another device. The
   second window does not take the size back.

5. Stop the second window with its close button.

   Result: The second away process exits.

### 6.7 VIEW-07 — A read-only device and a fixed page

1. Do VIEW-03 step 1 and look at the section **PAGE SIZE** of the menu.

   Result: The three buttons are disabled. The section gives the size of the
   page in numbers and says that the device has read-only access, so it
   cannot change the page size. Stop this window and start the first away
   window again.

2. Run the tests of the paths that have no manual task:

   ```sh
   cargo test -p horizon-core --lib -- mirror_page_size sync_mirror
   cargo test -p horizon-ui --bins -- mirror_page_size
   ```

   Result: All tests pass. They include a home that keeps the size of a
   panel (`viewport_control` is `FIXED`), which gets a note and no buttons, a
   home that does not answer a request, a home that does not report its page
   size, and a request that does not leave this device.

### 6.8 VIEW-08 - Browser frame rate follows the watch request

1. On an idle machine, run the frame rate measurement test:

   ```sh
   cargo test -p horizon-core --test sync browser_frame_rate:: -- --ignored --nocapture
   ```

   Result: The output shows `requested=10 delivered=<x.x>` and
   `requested=20 delivered=<x.x>`. The rate for `10` is `9.5` to `11`, the rate
   for `20` is `19` to `21`, and the still phase receives no frame.

### 6.9 VIEW-09 - An engine that cannot start on the home

1. Make a small shell script that exits with status 1:

   ```sh
   cat > "$T/fail-geckodriver.sh" <<'SH'
   #!/bin/sh
   echo "synthetic geckodriver failure" >&2
   exit 1
   SH
   chmod +x "$T/fail-geckodriver.sh"
   ```

   Result: `$T/fail-geckodriver.sh` exists and is executable.

2. Stop the home process, write a home config that uses that script as
   `geckodriver_command`, and start the home again. Firefox is still offered on
   the home, but it cannot start.

   ```sh
   kill "$HOME_PID"
   wait "$HOME_PID" 2>/dev/null || true
   cat > "$T/home/config-fail-firefox.yaml" <<YAML
   version: 11
   browser:
     geckodriver_command: $T/fail-geckodriver.sh
   workspaces:
     - name: Web
       terminals:
         - name: Docs
           kind: browser
           command: http://127.0.0.1:18731/browser-keyboard.html
   YAML
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" SHELL=/bin/bash \
     "$CANDIDATE" --config "$T/home/config-fail-firefox.yaml" home run --port 18797 > "$T/home.log" 2>&1 &
   HOME_PID=$!
   ```

   If Chromium needs `--no-sandbox` on the test computer, keep
   `extra_args: ["--no-sandbox"]` under `browser:`.

   Result: The away desktop reconnects to `demo-home` and shows the fixture page
   in `Docs` with `Chromium · Balanced` on the toolbar button.

3. Open the view menu of `Docs` and click `Firefox`.

   Result: The toolbar button shows `Switching to Firefox…`. It can show
   `Firefox · Balanced` for a short time. In less than 40 seconds it shows
   `Chromium · Balanced` again. A red line under the toolbar and in the menu
   says `Firefox could not start on the home. This page is on Chromium again.`.
   The fixture page shows again.

4. Wait 60 seconds without a new engine choice.

   Result: The red line goes away from under the toolbar and from the menu.

5. Stop the home and start it again with the normal `$T/home/config.yaml`:

   ```sh
   kill "$HOME_PID"
   wait "$HOME_PID" 2>/dev/null || true
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" SHELL=/bin/bash \
     "$CANDIDATE" --config "$T/home/config.yaml" home run --port 18797 > "$T/home.log" 2>&1 &
   HOME_PID=$!
   ```

   After the away desktop reconnects, open the view menu of `Docs` and click
   `Firefox`.

   Result: The toolbar button shows `Firefox · Balanced`, the fixture page shows
   in Firefox, and no red notice line appears.

### 6.10 VIEW-10 - Picture format in the view menu and in `horizon home devices`

> **CAUTION:** DO NOT RUN `VIEW-10` IN AN OFFLINE ENVIRONMENT OR WITHOUT
> APPROVING AN OUTBOUND HTTPS DOWNLOAD. Step 1 downloads the pinned OpenH264
> `2.7.0` archive from `https://ciscobinary.openh264.org/` into
> `$T/home/codecs/openh264/` and `$T/away/codecs/openh264/` and loads the
> verified shared library on both sides.

1. With the home and away desktop running from Setup (`sync.device_mirror.video_codec`
   at its default `auto`) and the `Docs` mirrored browser panel visible on the
   away desktop, wait up to 15 seconds for both sides to finish fetching and
   loading the pinned OpenH264 library, then open the view menu of `Docs`.

   Result: Under **PICTURE QUALITY**, above the two quality hints, the menu
   shows `Format: H.264` with no JPEG reason line. The page renders normally.

2. On the home, run `horizon home devices` against `$T/home`:

   ```sh
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" "$CANDIDATE" home devices
   ```

   Result: Below the paired device table, the command prints a
   `Browser panels watched now:` block with one line for `Docs` that shows
   `1 device · H.264`.

3. Close the away desktop window normally. Set `sync.device_mirror.video_codec`
   to `jpeg` in the private away settings store `$T/away/settings.sqlite`:

   ```sh
   python3 - "$T/away/settings.sqlite" <<'PY'
   import json, sqlite3, sys
   conn = sqlite3.connect(sys.argv[1])
   row = conn.execute("SELECT data FROM settings WHERE section = 'sync'").fetchone()
   data = json.loads(row[0]) if row else {}
   data.setdefault("device_mirror", {})["video_codec"] = "jpeg"
   conn.execute("UPDATE settings SET data = ? WHERE section = 'sync'", (json.dumps(data),))
   conn.commit()
   PY
   ```

   Result: The script exits with status `0` and `$T/away/settings.sqlite` holds
   `"video_codec": "jpeg"` under `sync.device_mirror`.

4. Start the away desktop again with the same private folder `$T/away`, show
   the `Docs` mirrored browser panel, and open its view menu:

   ```sh
   HORIZON_SYNC_NODE_ID=demo-away HORIZON_HOME="$T/away" "$CANDIDATE" > "$T/away.log" 2>&1 &
   ```

   Result: The page renders as JPEG. Under **PICTURE QUALITY**, above the two
   quality hints, the view menu shows `Format: JPEG` and the hint line
   `This device is set to JPEG.` without clipping.

5. On the home, run `horizon home devices` again:

   ```sh
   HORIZON_SYNC_NODE_ID=demo-home HORIZON_HOME="$T/home" "$CANDIDATE" home devices
   ```

   Result: The `Browser panels watched now:` block shows `Docs` with
   `1 device · JPEG (Not every watching device asked for H.264)`.

<a id="view-11"></a>

### 6.11 VIEW-11 — Return the same browser panel to an agent

Use [the handoff decision](../../architecture/browser-handoff.md).
Use the fixture server from step 1 of Setup. For this task, use a new
private home with one agent panel in place of `Docs`. Keep the roles and
ports separate for each run. Use the public `browser_*` MCP tools on that
agent panel. The page needs no account or private data.

1. For the local test, start the candidate window with this workspace on
   the isolated desktop.

   Result: The agent panel has no browser panel in its workspace.

2. Call `browser_create` with `visible: true`, `backend: chromium` and the
   URL of `browser-keyboard.html` from Setup.

   Result: `browser_panel` shows the same panel ID, `handoff_pending: false`
   and the `handoff` capability. The page shows **Section one**.

3. Start `browser_handoff` with the panel ID and the reason `Complete the demo`.

   Result: While the first call waits, the toolbar shows **Done — hand back
   to agent** below the address. The local panel shows the reason.

4. In a second MCP client of the same agent, examine `browser_panel`.

   Result: `handoff_pending` is true. A test call to `browser_snapshot`
   cannot read the page.

5. Decrease the width of the panel to 520 px.

   Result: The entire button stays visible. The page stays below the button.

6. Click **Done — hand back to agent**.

   Result: The first call returns `handoff_pending: false`. The control
   disappears. A new `browser_snapshot` on the same panel shows **Section one**.
   `browser_audit` shows one `handoff_done` from the person.

7. For this test only, start the same call with `timeout_millis: 1000`.

   Result: The call times out. The request and the control stay on the panel.

8. Resume the wait with `resume_request_id` from the error.

   Result: The same request stays active.

9. Stop only that second waiter.

   Result: The control stays visible. The agent still cannot read the page
   with `browser_snapshot`.

10. Repeat step 6.

    Result: A new snapshot works on the same panel. The audit has one
    more completion. The test does not need a new session.

11. In a new private home, repeat steps 1 to 10 with `backend: firefox`.

    Result: Both local engines give the same result.

12. **CAUTION** — Use only the private home. The new device gets control
    of the board. Keep the code private.

    For each engine, repeat steps 2 to 10 on a separate headless home with the paired desktop from Setup.

    Result: The mirror with **Full access** shows **Agent paused** and the
    same button. The mirror omits the reason. `browser_panel` on the home
    shows a watcher. Record the picture format. The same browser panel
    accepts agent actions only after the click.

13. **CAUTION** — Use a new private device and keep the code private.

    During another request, pair a **View & approve** device as in VIEW-03.

    Result: The **View & approve** mirror shows the restriction and no
    hand-back button. Only the original panel or a **Full access** mirror
    can complete the request.

14. On the headless home, start another request with `timeout_millis: 1000`
    while the **Full access** away window watches the panel.

    Result: The call times out. `browser_panel` shows `handoff_pending: true`
    and a `mirror` block with `watchers: 1`.

15. Call `browser_handoff` with `cancel: true` while the away window watches.

    Result: The call fails with `handoff_active`. `handoff_pending` stays `true`.

16. Stop the away window so nobody watches the panel.

    Result: After 2 seconds, `browser_panel` on the home omits the `mirror`
    field.

17. Call `browser_handoff` with `cancel: true`.

    Result: The call returns `handoff_pending: false`. The panel and its page
    stay open. `browser_audit` shows one `handoff_cancelled` record.

18. Open a second browser panel in the same workspace on the headless home.

    Result: `browser_list` shows two browser panels in the workspace.

19. Start the **Full access** away window again and show the first browser panel.

    Result: The mirrored panel shows the fixture page.

20. Stop the headless home process (`kill "$HOME_PID"`).

    Result: The mirrored panel shows `Connection to the home is lost. Picture
    and input return when the home reconnects.` below the toolbar. Back,
    Forward, Reload and **Done — hand back to agent** are disabled.

21. Start the headless home again on the same port and private folder.

    Result: The offline notice disappears. Reload, wheel scroll and hand-back
    work on the restored mirrored panel.

22. Run `cargo nextest run -p horizon-core -p horizon-ui -p horizon-sync-protocol -- handoff browser_panel_meta browser_action`.

    Result: Tests cover absent metadata, a late click, equal reasons, a
    replacement on mouse release, a failed send, unwatched cancel, offline
    mirror notice and a retry. The catalog changes without a new page frame.
    Older peers can omit the control.

### 6.12 VIEW-12 — Kind of the focused field

This task needs Chromium or Chrome, Firefox and `geckodriver`. Use the
`browserctl` source at the revision that `Cargo.toml` names.

1. In the `browserctl` checkout, run:

   ```sh
   cargo test -p browserctl-core --test field_focus_live -- --ignored --test-threads=1
   ```

   Result: The two tests pass. For each engine, the session reports the
   kind of a text field, a password field, a password field in a shadow root,
   a password field in a frame of the same origin, a frame of another origin,
   and a custom element with a closed shadow root. A checkbox and a new page report no field. A password field that
   the page changes to a text field reports a text field.

2. In the Horizon checkout, run
   `cargo nextest run -p horizon-sync-protocol -p horizon-core -- field_focus select_all_from_the_wire`.

   Result: The home sends each change of the kind one time. An unknown kind
   becomes `EMBEDDED`. Ctrl+A and Cmd+A select all.

3. Examine `BrowserFieldFocus` and `BrowserFrame` in
   `crates/horizon-sync-protocol/proto/horizon_sync_v2.proto`.

   Result: No field of the messages contains the text, the name or the label of a field.

## 7. Pass criteria

- VIEW-01 through VIEW-10 give the results above.
- For a change of the focused field, run VIEW-12.
- For a handoff change, run VIEW-11 for both engines. Keep evidence of the
  first wait and the stopped waiter. Include the candidate SHA-256.
- `cargo test -p horizon-core --lib -- mirror_quality mirror_page_size sync_mirror`
  passes.
- `cargo test -p horizon-core --lib -- sync::browser::tests sync::frame_pacing::tests` and
  `cargo test -p horizon-sync-protocol --test browser_v2` pass. They show that
  a home exports at most `n + 1` frames in `n` intervals with at least `3/4`
  interval between two frames, and that a higher request gets the `20` frames
  each second bound.
- `cargo test -p horizon-ui --bins -- mirror_engine mirror_menu mirror_page_size browser_widget::chrome`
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
