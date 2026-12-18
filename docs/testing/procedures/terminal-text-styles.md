---
procedure: terminal-text-styles
feature: terminal text styles and underlines
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Terminal text styles test procedure

## 1. Purpose

This procedure proves that a terminal panel draws bold, italic, bold-italic and all five underline styles distinctly while columns stay aligned across launch, zoom and resize.

## 2. Applicability

- Candidate: builds that change `crates/horizon-ui/src/terminal_widget/text_style.rs`, `crates/horizon-ui/src/terminal_widget/render.rs`, `crates/horizon-ui/src/app/bootstrap.rs`, or the bundled JetBrains Mono fonts.
- Platforms: Linux and macOS desktop builds.
- This procedure does not test: Device Sync mirror export, text editor panels, or custom user fonts.

## 3. Equipment and preconditions

- One candidate executable built from the commit under test.
- One isolated desktop fixture with a private home.

## 4. Setup

1. Start the isolated desktop fixture and launch the candidate with `--ephemeral`.

   Result: The candidate window opens on the isolated desktop.

2. Open one fixture terminal panel on the board.

   Result: The panel shows a shell prompt.

## 5. Tasks

### 5.1 TTS-01: Render faces, table alignment, underlines and fallback glyphs

1. Run the sample command in the fixture terminal:

```sh
printf 'plain \033[1mbold\033[0m \033[3mitalic\033[0m \033[1;3mbold-italic\033[0m\n'
printf '┌──────────┬──────────┐\n│ \033[1mColumn A\033[0m │ \033[1mColumn B\033[0m │\n├──────────┼──────────┤\n│ regular  │ \033[3mitalic  \033[0m │\n└──────────┴──────────┘\n'
printf '\033[4msingle\033[0m \033[4:2mdouble\033[0m \033[4:3mcurly\033[0m \033[4:4mdotted\033[0m \033[4:5mdashed\033[0m \033[4:3;58;5;196mred-curl\033[0m\n'
printf 'a中b🔥c\n\033[1ma中b🔥c\033[0m\n'
```

   Result: The terminal shows four distinct faces on line 1. The box-drawing borders of the table align vertically across the bold header row and the regular and italic body row. All five underline styles look distinct and stay inside their cell row. The `red-curl` word shows a red curly underline. The bold CJK and emoji line aligns column-for-column with the regular line above it.

2. Take a screenshot of the fixture terminal.

   Result: The evidence records the initial layout at 100% zoom.

### 5.2 TTS-02: Alignment after a zoom step

1. Zoom the board out one step (or to 75% zoom) and wait 300 ms.

   Result: The table vertical borders stay aligned. The bold, italic and bold-italic faces stay distinct. The five underline styles stay inside their cells without overlap.

2. Zoom the board back to 100% and wait 300 ms.

   Result: The table borders and styled lines match task TTS-01.

### 5.3 TTS-03: Alignment after a panel resize

1. Drag the corner resize grip of the fixture terminal to make the panel wider, then release.

   Result: The terminal redraws cleanly. The vertical table borders, underline styles and bold CJK and emoji line stay aligned.

2. Drag the corner resize grip to make the panel narrower, then release.

   Result: No glyph clips outside its column and no underline leaves its cell row.

## 6. Pass criteria

- Bold, italic and bold-italic text draw in distinct faces without changing the foreground colour.
- All vertical borders of the box-drawing table align after launch, after a zoom step and after a panel resize.
- Single, double, curly, dotted and dashed underlines look distinct and stay inside their cell bounds.
- The coloured underline uses the requested colour.
- Wide CJK and emoji glyphs inside bold align with the regular row above them.

## 7. Cleanup

1. Close the candidate window and stop the isolated desktop fixture.

   Result: No candidate or fixture process remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
