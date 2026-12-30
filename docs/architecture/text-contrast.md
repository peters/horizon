# ADR for the contrast of text colors

Accepted on 2026-12-30. This decision applies to the text tokens of the dark and the light theme in `crates/horizon-ui/src/theme.rs`.

## Context

`FG_DIM` is the color of captions, hints, ages and placeholders. Most of this text has a size of 10 to 12 points. Before this decision the contrast of `FG_DIM` was 4.15 to 4.78 in the dark theme, and 3.13 to 3.57 in the light theme. WCAG 2.x requires 4.5:1 for text of this size. Small text needs more contrast than large text, because its thin strokes do not fill a full pixel.

## Decision

1. Each text token has a contrast of 4.5:1 or more on each neutral surface: `BG`, `BG_ELEVATED`, `PANEL_BG`, `PANEL_BG_ALT`, the title bar and the toolbar.
2. The text levels keep their order on each surface: `FG`, `FG_SOFT`, the secondary text color, and then `FG_DIM`. A reader must see which text is less important.
3. `FG_DIM` is `#7A88A4` in the dark theme and `#636B76` in the light theme. The light theme mixes less of the surface into the secondary text color, so that this color stays between its neighbors.

### Limits

- `FG_DIM` does not reach 4.5:1 on a tinted or a selected fill. Use a stronger token there.
- This decision does not apply to disabled controls, terminal colors, state colors and borders. [The design guidelines](../design/guidelines.md#contrast) list their ratios.

## Verification

Run the unit tests on Linux or macOS. They need no service and no credential.

```bash
cargo nextest run -p horizon-ui -- theme
```

| ID | Rule and expected result | Check |
|---|---|---|
| TXC-1 | Rule 1. The weakest text token has a contrast of 4.5 or more on each neutral surface in the two themes. A darker `FG_DIM` in the dark theme, or a lighter one in the light theme, fails the test. | `every_text_color_is_readable_on_every_surface` |
| TXC-2 | Rule 2. On each surface, the contrast becomes lower for each level. | `every_text_color_is_readable_on_every_surface` |
| TXC-3 | Desktop check of the captions, hints and ages in the two themes. | [Text contrast test procedure](../testing/procedures/text-contrast.md), task TC-01 |
