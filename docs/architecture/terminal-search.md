# Terminal find mode on top of board search

Board search in the toolbar (`Primary+Shift+F`) runs `horizon_core::search_board`
over the extracted lines of each terminal panel and shows matches in a dropdown.
Before this change, when a person picked a result, the overlay cleared the query,
scrolled the panel one time, and left no highlight on the grid.

## Decision

Find mode extends the board search for one panel after a person picks a result
with `Enter` or a click. It adds no second search engine, no second text copy,
and no second shortcut.

- **Single engine and cached results.** Find mode stores only the panel ID, the
  current match index, and the saved vertical scroll position in
  `TerminalFindState` (`crates/horizon-ui/src/terminal_widget/find_highlight.rs`).
  It reads the panel's matches from the overlay's cached `SearchResults`.
- **Focus stays in the search field.** While find mode is active, keyboard focus
  stays in the toolbar search field. `Enter` or `ArrowDown` moves to the next
  match and `Shift+Enter` or `ArrowUp` moves to the previous match, with
  wrap-around. Each step scrolls the panel with
  `scroll_terminal_to_search_match`.
- **Keys of the search field do not go to the program in the panel.** The
  canvas collects the keys for the panels before the toolbar draws, and the
  text field of egui releases keyboard focus on `Enter` and on `Esc` in the
  same frame. The active panel then holds the keyboard and reads that key
  too. Without a rule, `Enter` on a query without a result runs the command
  that stands at the shell prompt, and `Esc` can interrupt a program in the
  panel. Thus, in each frame in which the search field has keyboard focus or
  had it when the frame started (`SearchOverlay::owned_keyboard`), the
  application removes `Enter`, `Esc`, `ArrowUp` and `ArrowDown` from the keys
  of the panels (`drop_search_field_keys`). Find mode also takes its keys out
  of the frame input (`take_find_key`). The rule applies with and without find
  mode. It does not apply when the search field has no focus: a person who
  clicks into the panel types into the program as usual, and find mode stays
  on until `Esc` in the search field or a query edit.
- **Count label and dropdown.** The search field shows the match position
  right-aligned (`3 of 12`, or `3 of 200+` at the match limit). The result
  dropdown stays hidden in find mode. When the person edits the query, find mode
  ends and the dropdown opens again.
- **Escape restores the panel.** `Esc` in find mode removes the highlight,
  restores the saved vertical scroll position through
  `scroll_terminal_to_rows_from_bottom`, clears the query, and returns keyboard
  focus to that terminal panel.
- **Live output refresh.** When terminal output arrives, the overlay refreshes
  results on its existing 250 ms interval. Find mode reads the new matches and
  clamps the current index. If the panel has zero matches, find mode ends and
  the dropdown can show again. The refresh keeps the index, not the text: when
  the oldest lines leave the history, the current match can become a different
  occurrence.
- **Find mode ends with its panel.** A closed panel prints no output, so the
  live refresh cannot see that it is gone. Each frame that draws the search
  field examines whether the find panel is still on the board and visible. If
  it is not, find mode ends and the overlay asks for one refresh, which removes
  the rows of that panel from the results. The query stays. The cost is one
  panel lookup for each frame, and only while find mode is active.
- **Separate highlight pass.** `Terminal::visible_search_highlights` maps only
  matches on visible rows with `partition_point` over the line-ordered match
  slice, using the same cell-width rules as `append_cell_text` (wide cells take
  two columns, zero-width scalars take none). `paint_find_highlights` paints
  translucent rectangles after `render_grid` through `GridViewport::cell_span_rect`,
  without modifying or invalidating `TerminalGridCache`.
- **A highlight never marks other text.** The matches come from a search
  snapshot that can be 250 ms old. The highlight pass places each match with
  the current line count of the grid, so a match moves with its text when new
  output grows the history. It then compares the text of the row with the
  searched line and paints only when they are equal. When the history is full
  or the program writes on the row, the highlight is absent until the next
  refresh. A wrong highlight is worse than an absent one.
- **Redraw surface.** Find mode adds no repaint request and no animation. The
  highlight pass runs only for the one panel in find mode, in frames that draw
  that panel: it does two binary searches and one row text comparison for each
  visible match row. Other panels pay one `Option` check per frame. The live
  refresh is the existing one of board search: it searches all visible panels
  at most every 250 ms while a query is set and output arrives. Find mode keeps
  the query set, so this cost continues until `Esc` or an empty query.
- **Limits.** Each panel keeps at most `horizon_terminal::MAX_MATCHES` (200)
  matches across at most 10,000 extracted lines. Soft-wrapped rows are not
  joined: a match inside one grid row is found, and a match across a soft wrap
  is not found. `full_text_lines` reads the active grid, so the alternate screen
  is searched only while it is active. Find mode has no shortcut of its own:
  it starts only from a board search result.

## Verification

Unit tests cover the normal flow and the boundary cases:

- No match and query edit: `search_overlay::tests::no_match_prevents_find_mode_and_query_edit_exits_find_mode`.
- Scrollback negative grid line and viewport highlight:
  `horizon_core::search::tests::scrollback_match_maps_to_negative_grid_line_and_highlights_when_scrolled`.
- Next, previous, wrap-around, and scrollback jump target:
  `search_overlay::tests::find_mode_keyboard_steps_next_prev_with_wrap_and_scrollback_target`
  and `terminal_widget::find_highlight::tests::step_next_and_prev_wrap_around`.
- Count label for normal and capped results:
  `terminal_widget::find_highlight::tests::format_match_count_handles_regular_and_capped_counts`.
- Soft-wrapped rows (inside-row match found, cross-wrap match not found):
  `horizon_core::search::tests::wrapped_lines_match_inside_each_row_and_not_across_soft_wrap`.
- Wide and combining characters before a match:
  `horizon_core::search::tests::wide_and_combining_characters_before_match_compute_exact_columns`.
- Horizontal scroll offset in the highlight paint pass:
  `terminal_widget::find_highlight::tests::paint_find_highlights_respects_horizontal_scroll`.
- Live output clamping and zero-match exit:
  `search_overlay::tests::find_mode_live_refresh_clamps_index_and_ends_when_empty`
  and `terminal_widget::find_highlight::tests::clamp_to_matches_clamps_or_ends_when_empty`.
- A closed or hidden find panel ends find mode without terminal output, and
  an open panel keeps it:
  `search_overlay::tests::find_mode_ends_without_terminal_output_when_its_panel_is_gone`.
- Alternate screen isolation:
  `horizon_core::search::tests::alternate_screen_searches_only_active_grid`.
- Output after the search (the highlight moves with its text, and a row with
  other text gets no highlight):
  `horizon_core::search::tests::output_after_the_search_moves_highlights_with_the_text_and_drops_changed_rows`.
- Find keys leave the frame input and other keys stay:
  `search_overlay::tests::find_mode_takes_its_keys_out_of_the_frame_input`.
- The search field owns the keys of the frame in which `Enter` or `Esc`
  releases its focus, and owns no key without focus:
  `search_overlay::tests::field_owns_the_keyboard_in_the_frame_in_which_a_key_releases_it`.
- The keys of the search field leave the keys of the panels and other keys
  stay:
  `app::actions::search::tests::search_field_keys_do_not_reach_the_panels_and_other_keys_do`.
- `Esc` clears query and returns the saved scroll position:
  `search_overlay::tests::find_mode_escape_clears_query_and_returns_saved_scroll`.

Run the tests with
`cargo nextest run -p horizon-core -p horizon-ui -E 'test(search) or test(find_) or test(field_owns)'`.

The real window is the proof that no key of the search field reaches the
program in the panel: task `KEYS` of
[the terminal search test procedure](../testing/procedures/terminal-search.md)
runs `cat -v` in the panel. The other tasks of the procedure cover the
highlights, the count, scroll restore, soft wrap, live output, the alternate
screen, no match, the light theme and a panel that closes during find mode.
