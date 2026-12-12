---
procedure: terminal-zoom-text-scale
feature: adaptive terminal text scale
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Adaptive terminal text scale test procedure

## 1. Purpose

This procedure proves that Horizon increases local terminal text size on a zoomed-out canvas. It also proves that mirrored panels, hidden Conversation terminals, and the off setting stay unchanged.

## 2. Applicability

- Candidate: builds that change `crates/horizon-core/src/canvas_zoom_boost.rs`, `crates/horizon-ui/src/terminal_widget/zoom_boost.rs`, `crates/horizon-ui/src/terminal_widget/mod.rs`, `crates/horizon-core/src/config/features.rs`, or `crates/horizon-ui/src/app/panels/`.
- Platforms: Linux and macOS desktop builds at normal DPI (`pixels_per_point` 1) and HiDPI (`pixels_per_point` 2).
- This procedure does not test: panel title chrome, Conversation view text, browser panels, device panels, or sync protocol messages.

## 3. Equipment and preconditions

- One Horizon build under test.
- One display at `pixels_per_point` 1 and one display (or scale factor) at `pixels_per_point` 2.
- One isolated config directory for the run (use `HORIZON_HOME` or `--config`).
- One synced away session with a mirrored terminal panel for Task `TZS-03`.

## 4. Expected on-screen font size

At `pixels_per_point` 1, one logical screen pixel equals one physical pixel. At `pixels_per_point` 2, multiply each logical screen size by 2 for physical pixels.

| Canvas zoom | Boost factor | Layer font size (pt) | Logical screen size (px) | Physical size at 2x DPI (px) |
|---|---|---|---|---|
| 150% | 1.00 | 13.00 | 19.5 | 39.0 |
| 100% | 1.00 | 13.00 | 13.0 | 26.0 |
| 75% | 1.21 | 15.50 | 11.6 | 23.3 |
| 57% | 1.44 | 18.50 | 10.5 | 21.1 |
| 50% | 1.50 | 19.50 | 9.75 | 19.5 |
| 40% | 1.50 | 19.50 | 7.8 | 15.6 |
| 25% | 1.50 | 19.50 | 4.9 | 9.8 |

## 5. Setup

1. Start Horizon with an isolated `HORIZON_HOME` directory.

   Result: Horizon opens with default settings and `Readable terminal text when zoomed out` set to on.

2. Open **Settings > General**.

   Result: The **APPEARANCE** card shows the **Readable terminal text when zoomed out** switch set to on.

3. Close Settings.

   Result: The canvas is visible at 100% zoom.

## 6. Tasks

### 6.1 TZS-01: Local terminal across zoom levels

1. Open a local shell terminal panel and run `tput cols; tput lines`.

   Result: The shell prints the column and row count for 100% zoom.

2. Zoom the canvas to 150% and wait 300 ms.

   Result: The terminal keeps the same column and row count as 100% zoom, and text draws at about 19.5 px.

3. Zoom the canvas to 75%, 57%, 50%, 40%, and 25% in turn, and pause 300 ms at each level.

   Result: At 75%, 57%, and 50%, text size matches the table in Section 4 and column count decreases. At 40% and 25%, boost stays at 1.5x and text shrinks with zoom.

4. Run `tput cols; tput lines` at 57% zoom.

   Result: The reported column count matches the visible width divided by the boosted character width.

5. Zoom smoothly from 100% to 57% with continuous scroll or pinch input, then stop.

   Result: No PTY resize occurs during the motion. One PTY resize occurs about 200 ms after the zoom stops.

6. Zoom back in from 57% to 100% and watch the terminal during the first 200 ms.

   Result: The smaller grid letterboxes without oversize text, then expands to the 100% grid after 200 ms.

### 6.2 TZS-02: Agent terminal and Conversation view switch

1. Open a local agent panel in Conversation view at 100% zoom.

   Result: The panel displays Conversation view.

2. Zoom the canvas to 57% and wait 300 ms.

   Result: The hidden PTY behind Conversation view does not resize.

3. Switch the panel from Conversation view to Terminal view while at 57% zoom.

   Result: Terminal view renders with the boosted base font (and width fit if the panel uses a fixed 120-column PTY).

4. Switch the panel back from Terminal view to Conversation view while at 57% zoom.

   Result: Conversation view returns with no duplicate agent output from a hidden PTY resize.

### 6.3 TZS-03: Mirrored terminal panel

1. Connect an away Horizon instance to a home with one shell panel.

   Result: The mirrored terminal panel appears on the away canvas.

2. Zoom the away canvas to 57% and wait 300 ms.

   Result: The mirrored panel keeps the home grid dimensions and unboosted base font size.

3. Return the away canvas to 100% zoom.

   Result: The mirrored panel displays with no local PTY resize.

### 6.4 TZS-04: Setting off

1. Open **Settings > General** and turn off **Readable terminal text when zoomed out**.

   Result: The switch moves to off and Settings saves the change.

2. Zoom the canvas to 57% on a local shell panel and run `tput cols; tput lines`.

   Result: The column count equals the 100% column count and text draws at about 7.4 px.

3. Turn **Readable terminal text when zoomed out** back on.

   Result: Local terminal text returns to the boosted size at 57% zoom.

### 6.5 TZS-05: HiDPI display (`pixels_per_point` 2)

1. Move the Horizon window to a display with `pixels_per_point` 2 (or run with 2x display scale).

   Result: The UI and terminal render at 2x physical resolution.

2. Repeat Task `TZS-01` steps 2 to 4 at 100%, 75%, 57%, 50%, 40%, and 25% zoom.

   Result: Logical column counts match normal DPI, and physical glyph heights match the 2x column in Section 4.

## 7. Pass criteria

- Every step in `TZS-01` through `TZS-05` matches its `Result:` line.
- No continuous repaint loop occurs after zoom settles.
- Mirrored panels and hidden Conversation terminals send zero local PTY resizes on canvas zoom.

## 8. Cleanup

1. Close the test Horizon window and remove the temporary `HORIZON_HOME` directory.

   Result: No test process runs and no temporary files remain.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
