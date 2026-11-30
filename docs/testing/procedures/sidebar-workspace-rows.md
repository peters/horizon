---
procedure: sidebar-workspace-rows
feature: The calm sidebar header, workspace rows, fold chevrons, and panel rows
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sidebar workspace rows test procedure

## 1. Purpose

This procedure makes sure that the sidebar keeps a fixed 210 px width with a
tracked `WORKSPACES` caption, workspace count, and vector icon controls (`+`
and `Fit`). It also makes sure that each workspace row displays a tile with
initials, a left-edge active bar, a factual second line, and a fold chevron
that expands or folds panel rows in flat and **Accordion Sidebar** modes.

## 2. Applicability

- Candidate: a build with the calm sidebar layout.
- Platforms: Linux.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES.
> Screenshots and recordings show the sidebar and the panels.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- The [local device smoke fixture](../../../scripts/device-smoke/README.md),
  `scripts/device-smoke/serve.py`, with `--native-view`, and a VNC viewer for
  the isolated desktop.
- A private configuration with **Accordion Sidebar** off and multiple
  workspaces:
  - `Checkout redesign`: two panels, for example two shell panels.
  - `billing-service`: one panel that prints output and waits.
  - `Horizon`: three or more panels.
  - Several additional workspaces so the list can scroll in a short window.

## 5. Setup

1. Start the fixture with the frozen candidate and the private configuration,
   and open a VNC viewer for `vnc_address`.

   Result: The candidate window shows the fixed 210 px sidebar on the left with
   the `WORKSPACES` caption, the workspace count, and the `+` and `Fit`
   buttons. Every workspace with panels starts expanded beneath a `v` chevron.

## 6. Tasks

### 6.1 HEADER: Caption and icon controls

1. Examine the top of the sidebar at normal width and at an 800 px window
   width.

   Result: The sidebar stays 210 px wide. `WORKSPACES`, the workspace count,
   `+`, and `Fit` stay on one line without clip or wrap.

2. Move the pointer onto `+`, then click `+`.

   Result: A tooltip shows `New workspace` and the button highlights. The click
   makes an empty workspace without a chevron and increases the workspace count
   by one.

### 6.2 ROWS: Calm workspace rows and active state

1. Examine `billing-service` while it is inactive and after its panel prints
   output.

   Result: The row has no card border at rest. It shows a `BS` tile in the
   workspace color, the workspace name, and the second line `1 panel` without
   terminal screen text.

2. Click `Horizon`.

   Result: `Horizon` becomes the active workspace with a tinted card and a 3 px
   accent bar at the left edge of the sidebar.

### 6.3 FOLD: Default visibility, manual fold, and Accordion Sidebar

1. With **Accordion Sidebar** off, click the `v` chevron on inactive
   `Checkout redesign`, then move the pointer away from the sidebar.

   Result: The panel rows of `Checkout redesign` collapse and its chevron hides
   at rest. The active workspace stays `Horizon`.

2. Move the pointer onto `Checkout redesign`, then click the `>` chevron.

   Result: A muted fill and the `>` chevron appear on the row. The click
   expands the panel rows again and changes the chevron to `v`.

3. Open **Settings** and select **Accordion Sidebar**.

   Result: Only the active workspace (`Horizon`) stays expanded. All other
   workspaces fold their panel rows.

4. Click the `Checkout redesign` workspace row in the sidebar.

   Result: `Checkout redesign` becomes the active workspace, expands its panel
   rows automatically, and folds `Horizon`.

5. Click the `v` chevron on `Checkout redesign`, then move the pointer away
   from the sidebar.

   Result: The panel rows of `Checkout redesign` collapse. Because
   `Checkout redesign` is the active workspace, its `>` chevron stays visible
   at rest so the operator can open the panels again.

6. Click the `>` chevron on `Checkout redesign`.

   Result: The panel rows of `Checkout redesign` expand again.

### 6.4 PANEL: Hover and focus on a panel row

1. Move the pointer onto an unfocused panel row in an open workspace, then move
   the pointer away.

   Result: The close button (`×`) appears on the row, then hides when the
   pointer leaves.

2. Press `Tab` until keyboard focus reaches an unfocused panel row.

   Result: The row shows its close button while it holds keyboard focus.

### 6.5 SCROLL AND THEME: Scroll area and Light/Dark appearance

1. Make the candidate window shorter than the workspace list and scroll with
   the mouse wheel over the sidebar.

   Result: The `WORKSPACES` header stays fixed at the top while the workspace
   list scrolls.

2. Switch **Appearance** between **Dark** and **Light** in **Settings**.

   Result: The caption, tiles, active bar, fold chevrons, and panel rows stay
   clear and readable in both themes.

### 6.6 DETACHED AND TOOLTIPS: Elided names and detached workspaces

1. Secondary-click `billing-service` and select **Open in New Window**, then
   examine its row in the main window.

   Result: The row shows the `NEW WINDOW` badge and does not clip the workspace
   name at 210 px.

2. Move the pointer onto a workspace whose name ends with `…`.

   Result: A tooltip shows the full workspace name.

### 6.7 SCREEN READER: Spoken names

1. Start Orca on the isolated desktop and move keyboard focus through the
   sidebar.

   Result: The caption buttons report `New workspace` and
   `Fit active workspace`. Each workspace row reports its name, its panel count
   when non-empty, and `in a new window` when detached. Fold chevrons report
   `Show panels` or `Hide panels`. Panel rows report their kind and label, and
   panel close buttons report `Close panel`.

## 7. Pass criteria

- 6.1 keeps the sidebar fixed at 210 px with `WORKSPACES`, count, `+`, and
  `Fit` unclipped at 800 px width.
- 6.2 renders calm 46 px workspace rows with a left-edge active bar and a
  panel-count second line without terminal screen text.
- 6.3 expands workspaces with panels by default when **Accordion Sidebar** is
  off, expands the active workspace automatically when **Accordion Sidebar** is
  on, keeps the `>` chevron visible when the active workspace is folded, and
  toggles panel rows with the chevron without a change to the active workspace.
- 6.4 shows panel close buttons only on hover or focus.
- 6.5 scrolls under the fixed header and stays readable in Light and Dark
  themes.
- 6.6 displays `NEW WINDOW` cleanly and shows elided names on hover.
- 6.7 gives caption controls, workspace rows, fold chevrons, and panel rows
  accurate spoken names.

## 8. Cleanup

1. Close the candidate window normally and make sure that the candidate process
   stops.
2. Close any external VNC viewer and stop `serve.py` with `Ctrl+C`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
