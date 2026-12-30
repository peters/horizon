---
procedure: zoomed-text
feature: sharp text on a zoomed canvas
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Zoomed text test procedure

## 1. Purpose

This procedure proves that the text of the canvas is sharp after a zoom, and that the text keeps its position.

## 2. Applicability

- Candidate: builds that change `crates/horizon-ui/src/zoomed_text.rs`, the canvas transform, or the version of egui.
- Platforms: Linux and macOS desktop builds. Use a screen of 1x, because the blur is easiest to see there.
- This procedure does not test: the size of the text on a zoomed canvas. Use [the adaptive terminal text scale procedure](terminal-zoom-text-scale.md) for it.

## 3. Equipment and preconditions

- One baseline executable built from the merge base, and one candidate executable built from the commit under test.
- One isolated desktop fixture with a private home, and a board that has two terminal panels with text.

## 4. Setup

1. Start the isolated desktop fixture with the candidate executable and `--ephemeral`.

   Result: The window opens on the isolated desktop at 100% zoom.

## 5. Tasks

### 5.1 ZT-01: Compare the text at three zoom levels

1. Zoom out two steps, and wait 1 second. Take a screenshot.

   Result: The workspace label, the panel titles and the terminal text have sharp edges.

2. Zoom out until the text of the panel titles is approximately half as large. Wait 1 second. Take a screenshot.

   Result: The text is sharp and complete. No glyph has a missing part.

3. Do steps 1 and 2 with the baseline executable.

   Result: The text of the baseline is blurred. Each word is at the same position in the two builds.

### 5.2 ZT-02: Zoom and move the canvas

1. Hold the zoom gesture for 3 seconds, and then stop.

   Result: The canvas follows the gesture without a pause. The text becomes sharp less than 1 second after the gesture stops.

2. Move the canvas in the two directions.

   Result: The text stays sharp and does not shake against its panel.

### 5.3 ZT-03: Select text and change the terminal

1. At a zoom that is not 100%, select one word in a terminal panel.

   Result: The selection covers the word under the pointer.

2. Run a command that prints new lines, for example `seq 1 200`.

   Result: The new lines are sharp, and they do not overlap the older lines.

3. Set the canvas to 100% zoom.

   Result: The text is the same as in the baseline, pixel for pixel.

## 6. Pass criteria

- The text is sharp less than 1 second after each zoom change.
- No text changes its position, its line breaks or its size compared with the baseline.
- A zoom gesture and a canvas movement do not become slower than in the baseline.

## 7. Cleanup

1. Close the candidate window and stop the isolated desktop fixture.

   Result: No candidate or fixture process remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
