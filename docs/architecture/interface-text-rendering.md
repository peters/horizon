# ADR for the rendering of interface text

Accepted on 2026-12-30. This decision applies to the text that the desktop application draws in Inter.

## Context

The text toolkit turns each glyph into a picture. Its auto-hinter is on by default. The auto-hinter moves the horizontal edges of a glyph to whole pixels, so that the edges look sharp.

On a screen of 1x, a glyph at 12 to 13 points has few pixels in height. The auto-hinter then makes the lower-case letters one pixel higher and closes the space between the dot and the stem of an `i` or a `j`. These sizes are the most frequent sizes of the interface. In the picture of the letter `i` at 12.5 and 13 points, the row below the dot had 59% to 72% of the ink of the stem. The reader saw a stem without a dot. The hard horizontal edges also made paragraphs look harsh.

JetBrains Mono does not have this problem. Its row below the dot has no ink at all sizes from 9.5 to 16 points when the auto-hinter is on. Without the auto-hinter, some sizes get up to 75%.

## Decision

1. Draw the upright and the italic Inter without hinting. The letters keep the proportions of the font, and their edges are softer. `typeface::interface_face` makes the font data of both faces, so that no other code sets this value.
2. Keep hinting for the four faces of JetBrains Mono. The terminal grid, code and numbers need clear rows, and the dots stay clear.
3. Keep the horizontal subpixel positions of the toolkit for all faces. Without them, the space between letters becomes uneven.
4. The example galleries use `interface_face` also, so that a gallery picture shows the same text as the application.
5. Do not use 13.5 points for Inter. At that size, hinting gave clear dots, but without hinting half of the stem ink is below the dot. The panel titles and the other text that had 13.5 points now have 14 points.
6. Use 12.5 points for the dense text of the interface that had 12 points, and 11 points for the text in lower case that had 10 points. These sizes have clear dots without hinting, and the text is also a little larger. Captions in capital letters stay at 10 points, because they have no dots. Text beside a control keeps its own width: it goes to the next line or ends in an ellipsis before it touches the control.

### Limits

- The effect depends on the size, because the space below the dot can lie across two pixel rows. The table gives the ink of the lightest row below the dot, as a part of the ink of the stem, from Regular to Semibold on a screen of 1x. Prefer the sizes 11, 12.5, 13, 14, 14.5 and 16 for new text.

  | Size in points | With hinting | Without hinting |
  |---|---|---|
  | 10 | 22% to 48% | 54% to 61% |
  | 11 | 24% to 49% | 0% to 6% |
  | 11.5 | 27% to 46% | 41% to 42% |
  | 12 | 58% to 71% | 45% to 47% |
  | 12.5 | 59% to 72% | 1% to 10% |
  | 13 | 59% to 72% | 15% to 16% |
  | 13.5 | 0% | 46% to 54% |
  | 14 | 0% | 4% to 19% |
  | 14.5 | 0% | 0% |
  | 15 | 0% | 27% to 32% |
  | 16 | 0% to 2% | 0% |

- On a screen of 2x the difference is small, because a glyph has more pixels.
- This decision does not change the text on a canvas that is not at 100% zoom. The canvas scales the pictures of the glyphs there.
- Rules 5 and 6 make a text 4% to 10% wider, so a long text truncates or wraps a little sooner. This decision does not change the size or the width of other text, and it does not change a weight or a color.

## Verification

Run the unit tests on Linux or macOS. They need no service and no credential.

```bash
cargo nextest run -p horizon-ui -- typeface::tests
```

| ID | Rule and expected result | Check |
|---|---|---|
| ITR-1 | Rules 1, 5 and 6. At 11, 12.5, 13 and 14 points, in Regular, Medium and Semibold, the row below the dot of an `i` has less than 30% of the ink of the stem. With hinting the test fails at 12.5 and 13 points. At 13.5 points it fails without hinting. | `the_dot_of_an_interface_i_stays_apart_from_its_stem` |
| ITR-2 | Rule 2 (boundary). At 10, 11.5, 13 and 14 points, the row below the dot of a terminal `i` has less than 10% of the ink of the stem. | `the_dot_of_a_terminal_i_stays_apart_from_its_stem` |
| ITR-3 | Rules 1 and 2. The two Inter faces have no hinting, and the terminal faces keep the default. | `interface_faces_are_not_hinted_and_terminal_faces_are` |
| ITR-5 | Rule 6 (boundary). The longest time of a paired device shows in full, on its own line if necessary, a long device name ends in an ellipsis, and the two texts stay clear of **Revoke**. | `the_text_of_a_device_row_stays_clear_of_revoke` |
| ITR-4 | End-to-end desktop check in the dark and the light theme. | [Interface text test procedure](../testing/procedures/interface-text.md), tasks IT-01 to IT-04 |
