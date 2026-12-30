---
procedure: interface-text
feature: rendering of interface text
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Interface text test procedure

## 1. Purpose

This procedure proves that the small text of the interface is easy to read: each `i` and `j` has a clear dot, and the terminal text does not change.

## 2. Applicability

- Candidate: builds that change `crates/horizon-ui/src/typeface.rs`, `crates/horizon-ui/src/app/bootstrap.rs`, the bundled Inter fonts, or the version of egui.
- Platforms: Linux and macOS desktop builds. Use a screen of 1x for the comparison, because the difference is small on a screen of 2x.
- This procedure does not test: the terminal text styles. Use [the terminal text styles procedure](terminal-text-styles.md) for them.

## 3. Equipment and preconditions

- One baseline executable built from the merge base, and one candidate executable built from the commit under test.
- One isolated desktop fixture with a private home.
- One program that enlarges a picture without smoothing.

## 4. Setup

1. Start the isolated desktop fixture with the baseline executable and `--ephemeral`.

   Result: The window opens on the isolated desktop.

2. Set the board to 100% zoom.

   Result: The zoom control shows 100%.

## 5. Tasks

### 5.1 IT-01: Compare the small text

1. Take a screenshot of the sidebar, the toolbar and one panel head.

   Result: The evidence records the baseline text.

2. Do the setup again with the candidate executable. Take the same screenshot.

   Result: The evidence records the candidate text of the same areas.

3. Enlarge the two screenshots by a factor of 5. Compare the words that have an `i` at 12.5 and 13 points.

   Result: In the candidate, each `i` has a dot with a darker row below it. Each of these words starts and ends at the same position as in the baseline.

4. Compare the title of the panel head.

   Result: The candidate title has a size of 14 points and is about 4% wider than the baseline title of 13.5 points. A long title can end with an ellipsis a little sooner.

### 5.2 IT-02: Make sure that the terminal text does not change

1. Run `printf 'i j il1 0O {} => horizon-ui\n'` in a terminal panel of the baseline and of the candidate.

   Result: The two terminal rows are the same, pixel for pixel.

### 5.3 IT-03: Examine the light theme

1. Open **Settings** and select the light theme.

   Result: The text of the sidebar, the toolbar and the panel heads stays dark and complete. No letter has a missing edge.

2. Select the dark theme.

   Result: The text is the same as in task IT-01.

### 5.4 IT-04: Examine the small text of the settings

1. Open **Settings** in the baseline and in the candidate. Take a screenshot of the **General** section.

   Result: If the baseline has explanations of 12 points, the candidate text is about 4% wider. A line can wrap one word sooner.

2. Read each explanation, chip and button in the candidate.

   Result: Each `i` has a visible dot. No text is on top of another text, and no text is outside its card.

## 6. Pass criteria

- Each `i` and `j` at 12.5 and 13 points has a visible dot in the two themes.
- Text at 12.5 and 13 points keeps its position and width.
- Panel titles have a size of 14 points and are about 4% wider than in a baseline that has titles of 13.5 points.
- The small text of the settings stays complete inside its card.
- The terminal text does not change.

## 7. Cleanup

1. Close the candidate window and stop the isolated desktop fixture.

   Result: No candidate or fixture process remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
