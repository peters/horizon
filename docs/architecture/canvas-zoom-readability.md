# ADR for readable panel text on a zoomed-out canvas

Accepted on 2026-12-12. This decision applies to the panels on the canvas.

## Context

The canvas is drawn through one transform. A panel at 57% canvas zoom shows
its text at 57% of the size that the user selected. The sidebar and the top
bar are outside the transform and keep their size. On a wide display the
user zooms out to see more panels, and the terminal text, the panel title
bar and the status line become too small to read. The user then has to zoom
in to read one panel and zoom out again to see the board.

A larger title bar takes height from the terminal body, so the PTY grid of
the panel depends on the zoom. A mirrored panel that holds a fit lease sends
its grid to the home. A grid that follows the zoom of the away device would
resize the terminal of the home each time the away user zooms.

## Decision

1. One curve gives the boost for the terminal text and for the panel head.
   `horizon_core::zoom_boost` returns 1 at 100% zoom and above. Below 100% it
   returns `zoom^-0.65`, with a maximum of 1.5. The on-screen size continues
   to decrease when the user zooms out, but slower than the zoom. An invalid
   zoom gives 1.
2. The setting `features.zoom_text_boost` (default on) controls the two
   boosts together. When it is off, each size is the same as before this
   decision. There is no second setting.
3. The panel head scales as one unit: the title bar, the status line, the
   Goal strip and the prompt bar. Their text, icons, hit targets and row
   heights use the same factor. `PanelChromeHeights` and `panel_body_size` in
   `horizon-core` are the only source of these heights. The draw path, the
   hit test and the PTY resize use them, so that a click hits the control
   that the user sees.
4. The outer size of a panel does not change. The body gets the height that
   remains. When the head is higher than a short panel, the body height is 0
   and not negative.
5. A zoom gesture gives at most one PTY resize for each local terminal. The
   resize occurs after the boost has been stable for 200 ms.
6. The grid of a mirrored panel does not depend on the canvas zoom. The fit
   lease and the resize commit of a mirrored panel compute the grid from the
   body without the boost. The mirrored body is drawn fitted into the body
   rect that remains. A zoom change on the away device sends no `FitPanel`
   to the home.
7. A terminal that is hidden behind the Conversation view keeps the PTY size
   without the boost, and so does the headless home.
8. The workspace header, the sidebar and the Conversation view body are not
   in the scope of this decision. The text of a mirrored terminal is not
   larger under this decision.

## Verification

Run the tests on Linux or macOS. They need no service and no credential.

```bash
cargo nextest run -p horizon-core -- canvas_zoom_boost
cargo nextest run -p horizon-ui -- chrome_boost fit_insets
```

| ID | Rule and expected result | Check |
|---|---|---|
| CZR-1 | Rule 1. The boost is 1 at 100% and above, about 1.44 at 57% and 1.5 at 50% and below. The on-screen size increases with the zoom. An invalid zoom gives 1. | `boost_matches_expected_screen_size_table`, `screen_size_is_strictly_monotonic_in_zoom`, `boost_is_continuous_at_one_and_at_cap` and `boost_handles_invalid_inputs_as_one` |
| CZR-2 | Rule 2. With the setting off, the bar height and the body height at 57% are the sizes without the boost. | `panel_chrome_boost_respects_enabled_flag_and_unity_at_or_above_one` and `setting_off_keeps_bar_height_and_body_height_unboosted_at_57_percent` |
| CZR-3 | Rules 3 and 4. At 100% and 150% the panel head is the same as without the boost. At 57% the bars are higher, the body is smaller, no part overlaps and the outer size is the same. A short panel gets a body height of 0. | `panel_chrome_at_100_and_150_percent_matches_unboosted_pixel_for_pixel`, `panel_chrome_at_57_percent_scales_bars_and_shrinks_body_without_overlap`, `panel_chrome_heights_and_body_size_scale_with_boost_and_preserve_outer_size` and `panel_body_size_clamps_to_zero_when_boosted_chrome_exceeds_short_panel` |
| CZR-4 | Rule 5. A zoom gesture from 100% to 57% gives one PTY resize after the settle time. | `zoom_gesture_produces_one_pty_resize_after_settle_with_boosted_bar` |
| CZR-5 | Rule 6. A fitted mirror that zooms to 57% keeps its lease rows and columns and sends no new `FitPanel`. Fit at 57% requests the same grid as Fit at 100%. | `away_fit_lease_grid_is_independent_of_canvas_zoom` |
| CZR-6 | Rule 7. A terminal behind the Conversation view gets no resize when the head scales at 57%. | `hidden_conversation_terminal_does_not_resize_when_chrome_boosts_at_57_percent` |
| CZR-7 | Rules 3 and 6 in a real window: the buttons of the title bar react at 57%, and the home grid of a fitted mirror is the same at 100% and at 57%. | [The adaptive terminal text scale procedure](../testing/procedures/terminal-zoom-text-scale.md), tasks TZS-03, TZS-06 and TZS-07 |
