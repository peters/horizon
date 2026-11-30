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
and `Fit`), that each workspace row displays a tile with initials, a left-edge
active bar, a factual second line without scraped terminal output, and a
hover/open fold chevron that expands or folds its panel rows cleanly.

## 2. Applicability

- Candidate: a build with the calm sidebar layout.
- Platforms: Linux.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES.
> Screenshots and recordings show the sidebar and the panels.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- The [local device smoke fixture](../../../scripts/device-smoke/README.md),
  `scripts/device-smoke/serve.py`, with `--native-view`, and a Horizon host
  with a VNC viewer for the fixture.
- A private configuration with multiple workspaces:
  - `Checkout redesign`: two panels (for example a shell and an agent/command).
  - `billing-service`: one panel that prints output and waits.
  - `Horizon`: three or more panels.
  - Several additional workspaces so the list can scroll on a shorter window.

## 5. Setup

1. Start the fixture with the candidate and the private configuration. Open a
   VNC viewer for its `vnc_address`.

   Result: The Horizon window shows the fixed 210 px sidebar on the left with
   the uppercase `WORKSPACES` caption, the workspace count beside it, and the
   right-aligned `+` and `Fit` icon buttons. All workspace rows start folded.

## 6. Tasks

### 6.1 HEADER: Caption and icon controls

1. Look at the top of the sidebar at normal width and after narrowing the
   window to 800 px wide.

   Result: The sidebar stays 210 px wide. `WORKSPACES`, the workspace count,
   `+`, and `Fit` remain on one line without clipping or wrapping.

2. Hover `+` and click it.

   Result: Hovering shows the tooltip `New workspace` and highlights the icon
   button. Clicking creates a new empty workspace and increments the caption
   count.

### 6.2 ROWS: Calm workspace rows and active state

1. Look at `billing-service` while it is inactive and has printed terminal
   output.

   Result: The row has no card border at rest, shows a `BS` tile in the
   workspace color, the workspace name, and the factual second line `1 panel`
   (no scraped terminal screen text).

2. Click `Horizon`.

   Result: `Horizon` becomes the active workspace with a subtle workspace-tinted
   card and a 3 px accent bar flush against the left edge of the sidebar. Its
   panel rows remain folded until its fold chevron is clicked.

### 6.3 FOLD: Expand and fold panel rows

1. Hover an inactive workspace row that has panels (`Checkout redesign`).

   Result: A muted hover fill appears and a right-edge `>` chevron appears.

2. Click the `>` chevron on `Checkout redesign`.

   Result: The chevron flips to `v` and stays visible, and the workspace's panel
   rows expand beneath it with a tree guide from the tile. The active workspace
   does not change.

3. Click the `v` chevron again.

   Result: The panel rows collapse and the chevron hides when the pointer leaves
   the row.

4. Enable **Accordion Sidebar** in Settings, expand `Checkout redesign`, then
   expand `Horizon`.

   Result: Expanding `Horizon` automatically folds `Checkout redesign`.

### 6.4 PANEL: Hover and focus a panel row

1. Expand a workspace with two or more panels. Move the pointer onto an
   unfocused panel row, then move it away.

   Result: Hovering shows the row close button (`×`); leaving hides it again.

2. Move keyboard focus onto a non-focused panel row with `Tab`.

   Result: The focused row shows its close button while it holds keyboard focus.

### 6.5 SCROLL AND THEME: Scrolling and Light/Dark appearance

1. Reduce the window height below the workspace list and scroll with the mouse
   wheel over the sidebar.

   Result: The `WORKSPACES` header stays pinned while the workspace list scrolls
   smoothly.

2. Switch Appearance between Dark and Light in Settings.

   Result: Caption, tiles, active bar, hover fills, fold chevrons, and panel
   rows remain crisp and readable in both themes.

### 6.6 DETACHED AND TOOLTIPS: Elided names and detached workspaces

1. Right-click `billing-service` and choose **Open in New Window**, then inspect
   its row in the main window.

   Result: The row shows the `NEW WINDOW` badge without clipping the workspace
   name at 210 px.

2. Hover a workspace with a name long enough to end with `…`.

   Result: A tooltip shows the full workspace name.

### 6.7 SCREEN READER: Spoken names

1. Start a screen reader on the fixture desktop, for example Orca, and move
   keyboard focus through the sidebar.

   Result: The caption controls announce `New workspace` and
   `Fit active workspace`. Each workspace row announces its name, its panel
   count when non-empty (for example `Horizon, 4 panels`), and `in a new window`
   when detached. Fold chevrons announce `Show panels` or `Hide panels`. Panel
   rows announce their kind, label, and `working` when active; panel close
   buttons announce `Close panel`.

## 7. Pass criteria

- 6.1 keeps the sidebar fixed at 210 px with `WORKSPACES`, count, `+`, and `Fit`
  unclipped at 800 px width.
- 6.2 renders calm 46 px workspace rows with left-edge active bar and factual
  panel-count second line (no terminal screen scraping).
- 6.3 expands and folds panel rows via the hover/open chevron without changing
  the active workspace, and enforces single-open behavior under Accordion
  Sidebar.
- 6.4 shows panel close buttons only on hover/focus.
- 6.5 scrolls smoothly under the pinned header and stays readable in Light and
  Dark themes.
- 6.6 displays `NEW WINDOW` cleanly and reveals elided names on hover.
- 6.7 gives caption controls, workspace rows, fold chevrons, and panel rows
  accurate spoken names.

## 8. Cleanup

1. Close Horizon normally in the fixture and verify the candidate PID exits.
2. Close any external VNC viewer and stop `serve.py` with `Ctrl+C`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
