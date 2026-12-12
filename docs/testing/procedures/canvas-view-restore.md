---
procedure: canvas-view-restore
feature: Canvas view of the main window after a restart
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Canvas view restore test procedure

## 1. Purpose

This procedure proves that the main window opens on the part of the board
that the person left, for a local board and for the board of a home on an away
device (`SYNC-114`). It also proves that the window does not open on an empty
area when the workspace that the person left is gone.

## 2. Applicability

- Candidate: a Horizon build that saves `board_views` in the session file.
- Platforms: Linux and macOS.
- This procedure does not test: the view of a detached workspace window (it
  fits its workspace when it opens), or the switch between the home board and
  the local board in one run (see `RIG-15` in
  [the sync contract procedure](sync-contract.md)).

## 3. Safety

The candidate, the test home and the away device use private home folders and
a loopback port. They do not touch the Horizon home of the person. Do the
tasks on an isolated desktop, for example
[the isolated desktop fixture](../../../scripts/device-smoke/README.md).

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- An X11 display for the windows, `xdotool` and a screenshot tool.
- No other process on port `18797`.
- A folder `$T` that this procedure owns, with the folders `local`, `tidy`,
  `home`, `away` and `away2` in it. Each folder has the mode `0700`.

## 5. Setup

1. Write `$T/board.yaml` with six workspaces and one shell panel in each:

   ```yaml
   version: 11
   features: {organize_workspaces_on_session_load: false}
   workspaces:
     - name: Notes
       terminals: [{name: notes shell, command: /bin/bash, size: [620, 420]}]
     - name: Build
       terminals: [{name: build shell, command: /bin/bash, size: [620, 420]}]
     - name: Docs
       terminals: [{name: docs shell, command: /bin/bash, size: [620, 420]}]
     - name: Review
       terminals: [{name: review shell, command: /bin/bash, size: [620, 420]}]
     - name: Deploy
       terminals: [{name: deploy shell, command: /bin/bash, size: [620, 420]}]
     - name: Far lab
       terminals: [{name: far lab shell, command: /bin/bash, size: [620, 420]}]
   ```

   Result: The file exists.

2. Copy the file to `$T/local/board.yaml`, `$T/tidy/board.yaml` and
   `$T/home/board.yaml`.

   Result: Each run has its own settings file. Horizon imports a settings
   file one time and keeps the result adjacent to it.

3. In `$T/tidy/board.yaml`, change `organize_workspaces_on_session_load` to
   `true`.

   Result: Only the `tidy` run arranges the workspaces at each start.

## 6. Tasks

### 6.1 VIEW-01 — Local board opens on the saved view

1. Start the candidate with a new session:

   ```sh
   HORIZON_HOME="$T/local" "$CANDIDATE" --config "$T/local/board.yaml" --new-session
   ```

   Result: The window shows the workspace **Notes**.

2. Click **Far lab** in the sidebar and wait for the view to stop.

   Result: The canvas shows the workspace **Far lab**. **Notes** is not in view.

3. Zoom out one step with Ctrl and the scroll wheel, then drag the canvas a
   short distance.

   Result: **Far lab** stays in view at the new zoom.

4. Close the window with the close button of the window manager. Select
   **End them and quit** if the window asks.

   Result: The candidate stops.

5. Start the candidate again without `--new-session`:

   ```sh
   HORIZON_HOME="$T/local" "$CANDIDATE" --config "$T/local/board.yaml"
   ```

   Result: The window shows **Far lab** at the same place and the same zoom as
   in step 3. It does not show **Notes** first.

### 6.2 VIEW-02 — The saved workspace is gone

1. In the window of VIEW-01, right-click **Far lab** in the sidebar, select
   **Close All Panels**, and select **Close all panels** in the dialog.

   Result: The workspace **Far lab** is empty. The view stays on it.

2. Close the window and start the candidate again as in VIEW-01 step 5.

   Result: The board has five workspaces, because Horizon does not keep an
   empty workspace. The window shows the workspace **Deploy** in full, and the
   sidebar shows **Deploy** as the selection. The window does not show an
   empty canvas.

### 6.3 VIEW-03 — The startup tidy keeps the view on its workspace

1. Start the candidate in the `tidy` folder with a new session:

   ```sh
   HORIZON_HOME="$T/tidy" "$CANDIDATE" --config "$T/tidy/board.yaml" --new-session
   ```

   Result: The main window opens maximized on the active workspace.

2. Click **Review** in the sidebar, wait for the view to stop, and close the
   window.

   Result: The candidate stops.

3. Start the candidate again without `--new-session`.

   Result: The workspaces are in one row, and the window shows **Review**. It
   does not jump to **Notes**, the first workspace of the row.

### 6.4 VIEW-04 — Home board on an away device opens on the saved view

1. Start a headless home and pair the away folder:

   ```sh
   HORIZON_HOME="$T/home" SHELL=/bin/bash "$CANDIDATE" --config "$T/home/board.yaml" home run --port 18797 &
   HORIZON_HOME="$T/home" "$CANDIDATE" --config "$T/home/board.yaml" home code
   HORIZON_HOME="$T/away" "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-test
   ```

   Result: The join command prints `Paired away-test with <home> (Full access).`

2. Start the away window:

   ```sh
   HORIZON_HOME="$T/away" "$CANDIDATE"
   ```

   Result: The window shows the home board with six workspaces.

3. Click **Far lab** in the sidebar, wait for the view to stop, and close the
   window.

   Result: The candidate stops.

4. Start the away window again.

   Result: When the home board shows, the window shows **Far lab** with its
   panel in focus. It does not show **Notes** in the lower half of an empty
   canvas.

5. Pan to **Docs**. Stop the home and start it again. Wait until the away
   window shows the board again.

   Result: The view stays on **Docs**. A later board of the same run does not
   move the view.

### 6.5 VIEW-05 — The saved home workspace is gone

1. With the away window on **Far lab**, close the away window.

   Result: The candidate stops.

2. Pair the folder `away2` as a second device. Two folders on one computer
   have the same device ID, and the home then replaces the first pairing, so
   set a different ID:

   ```sh
   HORIZON_HOME="$T/home" "$CANDIDATE" --config "$T/home/board.yaml" home code
   HORIZON_HOME="$T/away2" HORIZON_SYNC_NODE_ID=away-two HORIZON_SYNC_DEVICE_ID=dev-away-two \
     "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-two
   HORIZON_HOME="$T/away2" HORIZON_SYNC_NODE_ID=away-two HORIZON_SYNC_DEVICE_ID=dev-away-two "$CANDIDATE"
   ```

   Result: The second away window shows the home board.

3. In the second away window, right-click **Far lab** in the sidebar and
   select **Close Workspace on Home**. Then close that window.

   Result: The home board has five workspaces.

4. Start the first away window again.

   Result: The window can show the board of the offline cache for a moment,
   with **Far lab** in view. When the board of the home shows, the window
   moves to the workspace **Deploy**, which was the nearest to the saved
   view, and shows it in full. It does not stay on an empty canvas.

5. Do steps 1 through 3 again for the workspace **Deploy**. Then start the
   first away window and, while it shows the board of the offline cache, drag
   the canvas.

   Result: When the board of the home shows, the view stays where the drag
   left it.

### 6.6 VIEW-06 — A session file of an older build

1. Start a build without `board_views` in the folder of VIEW-01, pan to a
   workspace, and close it. Then start the candidate in the same folder.

   Result: The candidate opens the session with the view of the older build.
   It shows no error.

## 7. Pass criteria

- VIEW-01 and VIEW-04 show the workspace that the person left, at the same
  place in the window.
- VIEW-02 and VIEW-05 show a workspace, not an empty canvas.
- VIEW-03 shows the workspace that the person left after the startup tidy.
- VIEW-06 opens the session.

## 8. Cleanup

1. Close each window and stop the home with `kill` of its process ID.

   Result: No process of this procedure stays.

2. Delete the folder `$T`.

   Result: The private folders are gone.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
