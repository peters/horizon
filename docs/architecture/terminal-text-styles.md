# ADR for terminal text styles and underlines

Accepted on 2026-12-18. This decision applies to terminal panel rendering in `horizon-ui`.

## Context

Terminal applications use SGR bold, italic, bold-italic and styled underlines to mark headings, emphasis, links and diagnostics. Previously, the terminal grid renderer ignored `Flags::BOLD` and `Flags::ITALIC`, so styled cells drew in the regular face. The renderer also drew one plain line for all five underline flags. Users could not tell bold, italic, curly, double, dotted and dashed text apart inside a terminal panel.

## Decision

1. Bundle three static JetBrains Mono faces from release 2.304: `JetBrainsMono-Bold.ttf`, `JetBrainsMono-Italic.ttf` and `JetBrainsMono-BoldItalic.ttf`. Static faces keep the regular face byte-identical and add about 0.85 MB to the stripped executable.
2. Register each styled face as a named `egui::FontFamily` in `register_terminal_faces`, after `configure_fonts` builds the `Monospace` chain. Each styled family starts with its own face and then repeats the `Monospace` fallback chain in order.
3. Split batched text runs by line, column continuity, foreground colour and `TerminalFace`. Use `Flags::BOLD` and `Flags::ITALIC` only to choose the face. `Flags::DIM` alone stays regular. Do not allocate per cell on the batched path.
4. Keep identical glyph advance across all four faces as a tested invariant. Grid alignment depends on regular, bold, italic and bold-italic cells occupying the same column width.
5. Check once per grid rebuild whether the active font definitions register the three styled families. When any styled family is absent, map every face to `FontFamily::Monospace`. Do not use synthetic bold or synthetic slant, and do not panic on missing named families.
6. Do not brighten the foreground colour for bold cells. Bold changes the face only.
7. Draw the five underline flags distinctly inside the bottom rows of the cell rectangle:
   - Single (`Flags::UNDERLINE`): one horizontal line at `max.y - 1.5`.
   - Double (`Flags::DOUBLE_UNDERLINE`): two 1 px lines 2 px apart.
   - Dotted (`Flags::DOTTED_UNDERLINE`): three short segments spaced evenly across the cell.
   - Dashed (`Flags::DASHED_UNDERLINE`): one centred dash of 60% of the cell width.
   - Curly (`Flags::UNDERCURL`): one wave period of five points per cell.
   Keep the existing underline colour rule (`cell.underline_color()` or the text colour) and keep strikeout unchanged.

### Limits

- Glyphs that a styled JetBrains Mono face lacks, such as CJK characters and emoji, draw from the regular fallback chain. Their column position and width stay the same as in a regular run.
- The fallback chain has the emoji fonts of egui. From egui 0.38 they are not a part of `default_fonts`, so the workspace turns on the egui feature `monochrome_emoji_fonts`. Without this feature each emoji is a box in the terminal, in the conversation view and in a panel title. The glyphs have one colour. An emoji that is not in these fonts is still a box.
- This decision does not change Device Sync mirror exports, terminal text exports, or settings. The bundled JetBrains Mono faces are the only terminal faces.

## Verification

Run the unit tests on Linux or macOS. They need no service and no credential.

```bash
cargo nextest run -p horizon-ui -- terminal_widget::text_style configure_fonts_registers_terminal_style_families every_font_family_draws_emoji font_assets
```

| ID | Rule and expected result | Check |
|---|---|---|
| TTS-1 | Rules 1 and 2. `configure_fonts` registers all three styled faces and each family starts with its face then the `Monospace` fallback chain. All four JetBrains Mono files pass LFS hydration checks. | `configure_fonts_registers_terminal_style_families_with_monospace_fallbacks` and `crates/horizon-ui/tests/font_assets.rs` |
| TTS-2 | Rule 3. `TerminalFace::of` maps `BOLD`, `ITALIC`, `BOLD_ITALIC`, `DIM_BOLD` and `DIM` correctly. Mixed styled text splits runs by face. A uniform bold line stays in one batched text shape. | `terminal_face_maps_bold_italic_and_dim_flags` and `styled_runs_use_expected_font_families_and_batch_uniform_bold` |
| TTS-3 | Rule 4. `M`, `i`, `0` and `─` have identical advance across all four faces at 13.0 pt and 14.5 pt. | `all_four_faces_have_identical_glyph_advance_at_two_sizes` |
| TTS-4 | Rule 5 (boundary). A default `egui::Context` without the styled families draws bold, italic and bold-italic runs in `FontFamily::Monospace` and does not panic. | `default_context_without_terminal_faces_falls_back_to_monospace` |
| TTS-5 | Rule 7. All five underline flags produce distinct shape sets, and every stroke stays inside the cell rectangle. | `underline_styles_produce_distinct_shapes_inside_cell_rect` |
| TTS-6 | Limit (fallback). Wide CJK and emoji cells inside a bold run keep the same position and width as in a regular run. | `wide_cjk_and_emoji_in_bold_run_keep_regular_position_and_width` |
| TTS-8 | Limit (emoji fonts). The interface family, the terminal family and the bold terminal family have a glyph for common emoji and for the flag U+2691 that Agy writes in its title. | `every_font_family_draws_emoji_and_the_flag_of_an_agent_title` |
| TTS-7 | End-to-end desktop check after launch, after a zoom step and after a panel resize. | [Terminal text styles test procedure](../testing/procedures/terminal-text-styles.md), tasks TTS-01 to TTS-03 |
