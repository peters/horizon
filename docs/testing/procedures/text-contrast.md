---
procedure: text-contrast
feature: contrast of the text colors
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Text contrast test procedure

## 1. Purpose

This procedure proves that the dim text of the interface is readable, and that it is still weaker than the other text.

## 2. Applicability

- Candidate: builds that change a text token or a surface token in `crates/horizon-ui/src/theme.rs`.
- Platforms: Linux and macOS desktop builds.
- This procedure does not test: the colors in a terminal.

## 3. Equipment and preconditions

- One baseline executable built from the merge base, and one candidate executable built from the commit under test.
- One isolated desktop fixture with a private home, and a board that has two workspaces and three terminal panels.

## 4. Setup

1. Start the isolated desktop fixture with the candidate executable and `--ephemeral`.

   Result: The window opens on the isolated desktop at 100% zoom.

## 5. Tasks

### 5.1 TC-01: Compare the dim text in the two themes

1. Set the theme to `Dark`. Take a screenshot of the full window.

   Result: You can read the section captions, the ages in the sidebar, the hint in the search field and the history counters in the title bars.

2. Compare a dim text with the title beside it.

   Result: The dim text is clearly weaker than the title.

3. Set the theme to `Light`, and do steps 1 and 2 again.

   Result: The results are the same.

4. Take the same screenshots with the baseline executable.

   Result: The dim text of the candidate has more contrast. All text is at the same position in the two builds.

## 6. Pass criteria

- All dim text on a neutral surface is readable in the two themes.
- The order of the text levels is clear.
- No text or control moved.

## 7. Cleanup

1. Close the candidate window and stop the isolated desktop fixture.

   Result: No candidate or fixture process remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
