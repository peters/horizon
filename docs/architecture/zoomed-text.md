# ADR for sharp text on a zoomed canvas

Accepted on 2026-12-30. This decision applies to the text of each layer that the desktop application draws with a zoom transform.

## Context

The canvas is one transform. The text toolkit makes the picture of each glyph at the size of 100% zoom. At a different zoom, the transform makes the finished pictures larger or smaller, and the text looks blurred. Users keep the board at 50% to 90% zoom to see more panels, so they read blurred text most of the time.

The layout of a panel must not depend on the exact zoom. A text that wraps at a different word at each zoom step moves the controls below it.

## Decision

1. The plugin `ZoomedText` runs at the end of each pass. It replaces the glyph pictures of the visible text in each layer that has a zoom transform. The new pictures have the size of the text on the screen, and they lie on whole pixel rows.
2. Replace only the glyph pictures. The line breaks, the size, the rows, the backgrounds, the underlines and the colors come from the original layout. Pointer positions and text selection use the original layout, so they do not change.
3. Wait until the zoom has rested for 150 ms. During a zoom gesture, the transform scales the pictures as before. Without this rule, each step of a gesture would add all glyphs again to the glyph atlas.
4. Use a maximum of 4 ms for new layouts in one pass. The remaining text gets its sharp pictures in the next passes. Keep each result while its text is visible, so that a still board makes no new layout.
5. Keep the original pictures when the scaled layout does not have the same rows, the same number of glyphs and the same width. Blurred text is better than text at an incorrect position.
6. Release the results of a window when it closes. A closed window has no more passes, so each pass of the main window compares the stored windows with the open windows.

### Limits

- Text below 5 pixels on the screen keeps the scaled pictures, because it is not readable. Text above 96 pixels also keeps them, because it would fill the glyph atlas.
- Rotated text keeps the scaled pictures.
- At 100% zoom the plugin changes nothing.
- This decision does not change the text size on a zoomed canvas. [The ADR for readable panel text](canvas-zoom-readability.md) controls that size.
- Lines, icons that are drawn as shapes, and pictures are not in the scope.

## Verification

Run the unit tests on Linux or macOS. They need no service and no credential.

```bash
cargo nextest run -p horizon-ui -- zoomed_text
```

| ID | Rule and expected result | Check |
|---|---|---|
| ZTX-1 | Rules 1 and 3. At 60%, 80% and 125% zoom the first pass scales the pictures. After 150 ms, one pixel of a glyph picture is one pixel of the screen. A zoom that changes scales the pictures again. | `text_gets_sharp_pictures_after_the_zoom_rests` |
| ZTX-2 | Rule 2. From 50% to 200% zoom, each row keeps its position, size and background, and each glyph starts on a whole pixel row. | `sharp_text_keeps_its_rows_backgrounds_and_pixel_grid` |
| ZTX-3 | Limit (boundary). At 100% zoom the drawn text is the original layout. | `text_at_full_size_is_not_replaced` |
| ZTX-4 | Rule 5 and limits (failure). An empty text, a text of 4.2 pixels and a text of 112 pixels are not replaced. A truncated line keeps its characters. | `text_that_cannot_be_replaced_keeps_its_pictures` and `a_truncated_line_stays_sharp_or_keeps_its_text` |
| ZTX-5 | Rule 6. The results of a detached window stay while it is open. The first pass of the main window after it closes releases them. | `a_closed_window_releases_its_text` |
| ZTX-6 | End-to-end desktop check at several zoom levels, and during a zoom gesture. | [Zoomed text test procedure](../testing/procedures/zoomed-text.md), tasks ZT-01 to ZT-03 |
