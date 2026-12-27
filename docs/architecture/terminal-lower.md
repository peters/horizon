# A lower terminal keeps its rows

## Context

A terminal panel gets lower when a person makes the panel smaller, when a row
such as the Goal line appears, and when a person changes the view. The terminal
library then moves rows into the history only until the row of the cursor fits.
It cuts the rows below the cursor, also when they have text.

An agent program has its field, its status row and its menus below the cursor. At
a new size, Claude Code erases the screen and draws the last rows that fit. It
counts all rows above them as rows of the history. But the library did not move
them, so these rows of the answer were gone. They were also gone in the
Conversation view, which reads the same rows.

Measurements with Claude Code 2.1.358, an answer of 60 rows and a terminal of 113
columns. The library alone is the state before this decision.

| Change | The library alone | With this decision |
| --- | --- | --- |
| 24 to 22 rows | 2 rows lost | 0 lost, 0 doubled |
| 24 and 22 rows, three times | 6 rows lost | 0 lost, 0 doubled |
| 24 to 23, 21 or 14 rows | 1, 3 or 3 rows lost | 0 lost, 0 doubled |
| Five changes during output | 7 rows lost | 0 lost, 0 doubled |
| 24 to 22 rows with a draft or an approval menu | 2 rows lost | 0 lost, 0 doubled |
| 30 rows of 120 columns to 24 of 113, one time | 2 rows lost | 0 lost, 0 doubled |
| 24 to 22 rows with an open slash menu | 1 row lost | 0 lost, 1 doubled |

Codex 0.180.0 draws its history again at each new size. It loses and doubles no
row, with and without this decision.

## Decision

- `crates/horizon-core/src/terminal/lower.rs` gives a local terminal its new size.
  Before the terminal gets lower, rows at the top of the screen go into the
  history until the last row with text and one more row fit.
- The one more row is there because Claude Code 2.1.358 ends its frame with a
  blank row. Without it, the program and the terminal differ by one row, and one
  row of the answer is lost at each change.
- The rule applies only in the main screen, and only when a row below the cursor
  has text. In all other cases the library alone does the change.
- The row of the cursor stays on the screen.
- When the terminal gets narrower at the same time, lines wrap and move rows into
  the history too. These rows count. If the wraps move enough rows, the library
  alone does the change. If not, the terminal gets narrower first, and then only
  the other rows move.
- The rule does not know the program. The cursor, the saved cursor, the selection,
  the marks and the view of a person who scrolled up stay on their rows.

Reason: a lost row is worse than a doubled row, because the person cannot get it
back. The rule uses only the screen, so it also holds for a shell that shows a
list below its cursor, and for a later program.

Limits:

- When a menu closes at the new size, the program draws rows of the answer that
  are in the history already. These rows are there two times, also in the
  Conversation view. No row is lost.
- In a terminal that has fewer rows than the program has from its prompt to the
  end of its frame, rows below the cursor are still cut.
- When the terminal gets lower and much narrower, one or two rows of an answer
  with short lines can be there two times. From 30 rows of 120 columns to 24 rows
  of 90, the library alone loses one row at each change in place of this.
- When a list stands below the cursor of a shell and the terminal gets much
  narrower too, a row of the list can still be lost. The library alone loses three.
- A size change without a change of the height is not part of this decision.
  Claude Code doubles rows when the terminal gets narrower, and it doubles more
  rows when the lines of the answer wrap. This decision does not change that.
  Refer to
  [Claude panel rendering](claude-panel-rendering.md).
- A program in the alternate screen hides the main screen. A size change in this
  time follows the library.

## Verification

Run `cargo nextest run -p horizon-core -- terminal::lower`.

| Check | Expected result | Test |
| --- | --- | --- |
| Real output of Claude Code | The answer has each row one time at each size. | `a_real_answer_stays_whole_at_each_size` |
| The fault is in the recordings | The library alone loses two rows each time. | `the_library_alone_loses_rows_of_each_recording` |
| Lower and higher, short and long answers | No row is lost or doubled. | `a_lower_terminal_loses_and_doubles_no_row_of_an_answer` |
| Lower and narrower | No row is lost, and no more rows are doubled than the library loses or doubles. | `a_lower_and_narrower_terminal_loses_no_row_and_doubles_no_more_than_the_library` |
| Lower and wider | No row is lost. | `a_lower_and_wider_terminal_loses_no_row` |
| No text below the cursor, alternate screen, not lower | The result is the same as with the library. | `a_terminal_with_no_text_below_the_cursor_changes_as_the_library_does_it` |
| Very low terminal | The row of the cursor stays on the screen. | `the_row_of_the_cursor_stays_on_the_screen`, `a_lower_terminal_cuts_a_row_only_to_keep_the_row_of_the_cursor` |
| Arbitrary text and sizes | The terminal keeps at least the text that the library keeps. In a narrower terminal the difference is at most the text of one row. | `no_new_size_cuts_more_than_the_library` |
| Menu that closes | Two rows are doubled and none is lost. | `a_menu_that_closes_at_the_new_size_doubles_its_rows_and_loses_none` |
| Selection, saved cursor, view | They stay on their rows. | `a_selection_the_saved_cursor_and_the_view_stay_on_their_rows` |
| Line IDs and marks | Each line keeps its ID and its mark. | `each_line_keeps_its_id`, `a_mark_of_the_person_stays_on_the_line_that_it_marks` |
| Away device | It has the same rows as the home at each size. | `sync_an_away_device_has_the_rows_of_its_home_at_each_size` |
| Conversation view | It shows each row one time, and a doubled row two times. | `the_conversation_shows_each_row_one_time`, `the_conversation_shows_a_doubled_row_two_times` |
| Live panel | The answer is whole after the panel gets lower. | `CV-337` in [conversation-view.md](../testing/procedures/conversation-view.md) |
