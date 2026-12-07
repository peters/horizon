---
procedure: small-window-overlays
feature: The minimap across display sizes and the work-review card in small windows
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Small-window overlays test procedure

## 1. Purpose

Check that the minimap hides on narrow boards, keeps workspaces in proportion
across display sizes and shows readable names on wide boards. Check that
**Review work before continuing (1)** keeps one compact row for each panel at
`800 x 600`.

## 2. Applicability

- Candidate: each candidate that changes `minimap.rs`, `minimap/` or `work_resume.rs`.
- Platforms: Linux, with the fixture.
- This procedure does not test: detached workspace windows or actual agent
  continuation runs.

## 3. Equipment and preconditions

- A frozen candidate and its SHA-256.
- The [fixture](../../../scripts/device-smoke/README.md).
- A VNC viewer that shows a live view of the isolated desktop.
- A state path that this task owns.

## 4. Setup

1. Make a synthetic stand-in script `claude` in `<state>/bin/claude` that
   prints one line and waits on standard input.

   Result: `<state>/bin/claude` is executable and sends nothing to a network.

2. Write a saved session under `<state>/data/home/.horizon/sessions` with one
   workspace and one `Claude` panel whose `work_resume.enabled` value is `true`.

   Result: The private home holds one restored agent panel without continuation
   evidence.

3. Start the fixture with `--native-view`, `--saved-session`, `--reuse-state`,
   `PATH=<state>/bin:/usr/bin:/bin`, the frozen candidate and the state path.

   Result: The fixture prints a manifest with a `vnc_address`.

4. Open that `vnc_address` in a VNC viewer.

   Result: The VNC viewer shows the candidate window with one workspace and one
   panel on the board.

## 5. Tasks

### 5.1 MAP — The minimap hides on a narrow board and returns on a wide board

1. Set the candidate window size to `1280 x 800`.

   Result: The minimap shows in the lower right corner of the board. The panel
   has room beside the minimap.

2. Set the candidate window size to `1024 x 640`.

   Result: The board shows no minimap. Nothing covers the workspace header or
   any part of the panel.

3. Set the candidate window size to `800 x 600`.

   Result: The board shows no minimap.

4. Set the candidate window size to `1280 x 800` again.

   Result: The minimap shows in the lower right corner of the board again. With
   the default settings, the minimap shows only when the board is at least
   `996 x 384` points.

### 5.2 MAPSHAPE — The minimap keeps the shape of the board

1. Make three more workspaces with one panel each. Push **Ctrl+Shift+A** so
   that the four workspaces are in one row.

   Result: The minimap is wider than it is high. Each workspace in the minimap
   has the same shape as on the board: a square panel stays square.

2. Set the candidate window size to `2560 x 1400`.

   Result: The minimap grows with the window. It stays in the lower right
   corner and takes less than a third of the board width.

3. Click the middle of a workspace in the minimap.

   Result: The board moves so that this point of the workspace is in the
   middle of the board.

4. Set the candidate window size to `1280 x 800` again.

   Result: The minimap has its configured size again.

### 5.3 BANNER — The work-review card keeps one row for each panel

1. Set the candidate window size to `800 x 600`.

   Result: **Review work before continuing (1)** shows at the top of the board.

2. Examine the row under **Review work before continuing (1)**.

   Result: The panel name, `Automatic continuation is not verified for this
   session.` and **Resume work** stand on one row. **Resume work** stays at the
   right end of the row, and the card height fits its heading and one row.

3. Move the pointer onto the shortened reason text that ends with `…`.

   Result: A tooltip shows the full sentence `Automatic continuation is not
   verified for this session.`.

### 5.4 WIDE — Read and select a workspace on a 5K screen

1. Start the fixture on a `5120 x 1440` desktop. Use 100 percent display scale.
   Set the window width to `5120` pixels.

   Result: The board fills the width of the desktop.

2. Put 18 workspaces in one row. Give each workspace a short name and a
   panel of `1200 x 620` points. Put the workspaces about `1600` points apart.
   Add a second panel below the first in one workspace.

   Result: Both ends of the row show in the minimap. The map takes about a
   third of the board width. Each panel is at least 32 pixels high.

3. Read the name at the far end of the minimap. Click the panel below that name.

   Result: The name is legible. The board shows the selected panel.

4. Drag across the minimap to the other end of the row.

   Result: The board view follows the pointer. The panels keep their
   proportions in the minimap.

5. Reduce the window to `1024 x 640`, then restore the 5K width.

   Result: The minimap hides in the small window. The names and panels return
   to their previous size and color before the pointer enters the map.

### 5.5 SIZES — Compare the minimap across window sizes and display scales

1. Show the sidebar. Put six workspaces in two rows of three. Give each
   workspace a short name and one panel. Set the window to each size below.

   | Window in pixels | Display scale | Expected result |
   |------------------|---------------|-----------------|
   | `800 x 600`, `1024 x 640`, `1080 x 1920` | 100 percent | The minimap hides. |
   | `1280 x 720`, `1366 x 768`, `1920 x 1080` | 100 percent | Both rows show in the lower right corner. |
   | `1440 x 2560`, `3440 x 1440`, `5120 x 1440` | 100 percent | The grid keeps its shape in portrait and wide windows. |
   | `2560 x 1440` | 100 percent | Each workspace has a clear name and a separate panel. |
   | `3840 x 2160` | 150 percent | The minimap has the same proportions as in the previous row. |
   | `5120 x 2880` | 200 percent | The minimap has the same proportions as at 100 and 150 percent. |

2. Move all six workspaces into one column. Set the portrait window to
   `1440 x 2560` pixels at 100 percent scale.

   Result: The minimap is taller than it is wide. Both ends of the column
   show. The map takes at most a third of the board width and half its height.

3. Move the pointer over a workspace with a shortened name.

   Result: The tooltip shows the name. The map stays in the lower right corner.

## 6. Pass criteria

- In task 5.1, the minimap hides at `800 x 600` and `1024 x 640`, and it shows
  again at `1280 x 800` without covering the panel.
- In task 5.3, the panel name, the reason text and **Resume work** stay on one
  row at `800 x 600`, and the tooltip shows the full reason text.
- In task 5.4, both ends of the row show. The names can be read and the panels
  can be selected on the 5K screen.
- In task 5.5, each window gives the expected result in the table. The row
  and column layouts keep their proportions at each display scale.

## 7. Cleanup

1. Close the candidate window with the close button of the window manager.

   Result: The candidate and the fixture stop.

2. Close the external VNC viewer.

   Result: The VNC viewer releases its connection.

> **CAUTION:** REMOVE ONLY THE STATE PATH AND THE FROZEN CANDIDATE OF THIS
> TASK. If you remove another path, another run loses its state.

3. Remove the state path of this task.

   Result: The state path is gone.

4. Remove the frozen candidate of this run.

   Result: The frozen candidate is gone.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
