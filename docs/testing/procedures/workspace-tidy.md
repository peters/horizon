---
procedure: workspace-tidy
feature: Tidy Workspaces (Ctrl+Shift+A) and the tidy at session load
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Tidy Workspaces test procedure

## 1. Purpose

This procedure proves that **Ctrl+Shift+A** and the tidy at session load
arrange the panels of each workspace with its layout, use Grid for a workspace
with panels that the person placed by hand, and put the workspaces in one row
in sidebar order.

## 2. Applicability

- Candidate: a build that has the command **Tidy Workspaces**.
- Platforms: Linux and macOS.
- This procedure does not test: Device Sync pairing. It tests only the effect
  of the tidy on a mirror workspace.

## 4. Equipment and preconditions

- The candidate binary and its recorded SHA-256.
- A task-owned isolated desktop. On Linux, use
  `python3 scripts/device-smoke/serve.py --native-view`.
- An empty private Horizon home for the candidate (`HORIZON_HOME`).

## 5. Setup

1. Start the candidate on the isolated desktop with the empty home.

   Result: The candidate window opens with one workspace.

2. Make the workspaces `alpha`, `beta` and `gamma`. Add three **Shell** panels
   to `alpha`, one panel to `beta` and two panels to `gamma`.

   Result: The sidebar shows `alpha`, `beta` and `gamma` in this order.

3. Drag the panels of `alpha` so that they overlap. Drag `beta` below
   `gamma`, and drag `gamma` far to the right.

   Result: The workspace `alpha` shows **Manual** placement. The workspaces
   are not in one row.

## 6. Tasks

### 6.1 TIDY-01 — Tidy with the shortcut

1. Push **Ctrl+Shift+A**.

   Result: The panels of `alpha` move into a grid without overlap, and the
   layout control of `alpha` shows **Grid**. The workspaces `alpha`, `beta`
   and `gamma` are in one row, left to right in sidebar order, with one top
   edge. The view shows the active workspace.

2. Push **Ctrl+Shift+A** again.

   Result: No panel and no workspace moves.

### 6.2 TIDY-02 — Keep a selected layout

1. Set the layout of `gamma` to **Rows**. Drag one panel of `gamma` away from
   its slot, then set **Rows** again so that `gamma` keeps the preset. Push
   **Ctrl+Shift+A**.

   Result: `gamma` keeps **Rows**. Its panels are in rows.

### 6.3 TIDY-03 — Tidy at session load

1. Drag the panels of `beta` and move `alpha` below the row. Close the
   candidate normally. Start it again with the same home.

   Result: A short **Preparing session view…** overlay shows. Then the
   panels of each workspace are arranged, and the workspaces are in one row in
   sidebar order.

2. Open **Settings**, clear **Organize Workspaces on Session Load** and save.
   Move `alpha` below the row. Close and start the candidate again.

   Result: `alpha` stays below the row. No overlay shows.

### 6.4 TIDY-04 — Detached workspace

1. Set **Organize Workspaces on Session Load** again. Detach `beta` into its
   own window. Push **Ctrl+Shift+A** in the main window.

   Result: `alpha` and `gamma` line up in one row. The window of `beta` and
   the panels in it do not change.

### 6.5 TIDY-05 — Mirror workspace (Device Sync)

Use a paired **Full access** device for the first two steps and a **View & approve** device for the last step.

1. On the home, give the first workspace two panels, move its second panel
   below the first and move two other workspaces far apart with different top
   edges. Select the home board on the away device and push **Ctrl+Shift+A**.

   Result: The home arranges the panels, then puts the three workspace frames
   in board order with a common top edge and 80 canvas points between frames.
   The next board update shows the same row on the away device. Its active
   workspace stays in view. Shrink the away window until the workspace frame
   is taller than the canvas and press the shortcut again. The workspace
   title stays visible at the same zoom, and the row keeps its spacing.

2. Select the local board and tidy it. Return to the home board, then restart
   the away device and open the home board again.

   Result: The home still publishes the same row. A local tidy and a session
   load arrange only local workspaces.

3. Try the remote shortcut with a **View & approve** role.

   Result: Horizon explains that the board requires **Full access**. The home
   keeps its positions.

## 7. Pass criteria

- Each task gives its result on the recorded candidate.
- No panel overlaps another panel in a tidied workspace.

## 8. Cleanup

1. Close the candidate window normally. Stop the isolated desktop fixture.

   Result: No candidate process stays. The private home of the candidate is
   deleted.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
