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
columns. The library alone is the state before this decision. In the last two
rows of the table, the terminal has 120 columns, and the first text on the screen
is a message of the person.

| Change | The library alone | With this decision |
| --- | --- | --- |
| 24 to 22 rows | 2 rows lost | 0 lost, 0 doubled |
| 24 and 22 rows, three times | 6 rows lost | 0 lost, 0 doubled |
| 24 to 23, 21 or 14 rows | 1, 3 or 3 rows lost | 0 lost, 0 doubled |
| Five changes during output | 7 rows lost | 0 lost, 0 doubled |
| 24 to 22 rows with a draft or an approval menu | 2 rows lost | 0 lost, 0 doubled |
| 30 rows of 120 columns to 24 of 113, one time | 2 rows lost | 0 lost, 0 doubled |
| 24 to 22 rows with an open slash menu | 1 row lost | 0 lost, 1 doubled |
| A drag of the panel from 33 to 30 rows and back, one time | The message and two blank rows lost | 0 lost, 0 doubled |
| The same drag, three times | 9 rows lost | 0 lost, 0 doubled |

The rows that are lost are not only rows of an answer. They are the rows at the top
of the screen, thus also a message of the person. A drag gives the terminal each
size on its way, and the program gets a size only when 80 ms have passed.

A slow drag gives the program one size at a time. In a fast drag the panel can have
the next size before the program has drawn a frame for the last one. The frame
then has more rows than the terminal. It moves rows into the history that this
decision has put there already, and they are there two times. In a drag in a
Horizon panel, the program got 39, 38 and 37 rows with 0.09 to 0.11 seconds
between them, and it drew each frame 4 to 8 ms after its size. One row was doubled
each time that the panel went from 39 to 37 rows. No row was lost.

The next table has three drags with an answer of 60 rows, in the order in which
Horizon gives the sizes. The drags had 8, 30 or 95 ms for each row and 16, 33 or
100 ms for each picture. The numbers are the smallest and the largest result.

| Drag, three times | This decision without the wait | With the wait |
| --- | --- | --- |
| 39 to 37 rows and back | 0 lost, 0 to 1 doubled | 0 lost, 0 doubled |
| 39 to 28 rows and back | 0 lost, 1 to 10 doubled | 0 lost, 0 doubled |
| 39 rows of 120 columns to 28 of 111, and back | 0 lost, 5 to 10 doubled | 0 lost, 1 to 5 doubled |

In the same drags, the library alone lost up to 29 rows and doubled up to 9.

Codex 0.180.0 draws its history again at each new size. It loses and doubles no
row, with and without this decision.

Codex has the last row of its approval menu below the cursor. The library alone
cuts that row when the buttons of Horizon take three rows from the terminal. The
menu then came back in two different drawings. With this decision the menu stays
complete, and the drawing of Codex has the same rows. This was measured in
terminals of 24 and 36 rows.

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
- The program gets 40 ms to draw after each size that it gets. In this time the
  terminal does not get lower when that change moves rows into the history by this
  rule. Horizon keeps the newest size and uses it when the time is over. A higher
  size and all other changes do not wait.
- The wait does not stop a thread. The panel asks for one more picture and shows
  the text at the size that it has, a little smaller, until then.
- The rule does not know the program. The cursor, the saved cursor, the selection,
  the marks and the view of a person who scrolled up stay on their rows.

Reason: a lost row is worse than a doubled row, because the person cannot get it
back. The rule uses only the screen, so it also holds for a shell that shows a
list below its cursor, and for a later program. The wait has a limit in time,
because Horizon cannot see when a frame is complete, and a program can be busy.

This is not the lockstep resize of
[Claude panel rendering](claude-panel-rendering.md). That one held the terminal
back before each size went to the program. Here the terminal waits only after it,
and only before it gets lower.

Limits:

- When the program draws its frame more than 40 ms after its size, a drag can
  still double rows. It loses no row.
- When a menu closes at the new size, the program draws rows of the answer that
  are in the history already. These rows are there two times, also in the
  Conversation view. No row is lost.
- In a terminal that has fewer rows than the program has from its prompt to the
  end of its frame, rows below the cursor are still cut.
- When the terminal gets lower and much narrower, one or two rows of an answer
  with short lines can be there two times. From 30 rows of 120 columns to 24 rows
  of 90, the library alone loses one row at each change in place of this.
  A fast drag of the corner that also makes the terminal narrower can double rows
  too, as in the table.
- When a list stands below the cursor of a shell and the terminal gets much
  narrower too, a row of the list can still be lost. The library alone loses three.
- A size change without a change of the height is not part of this decision.
  Claude Code doubles rows when the terminal gets narrower, and it doubles more
  rows when the lines of the answer wrap. This decision does not change that.
  Refer to
  [Claude panel rendering](claude-panel-rendering.md).
- When an approval menu of Codex is about as high as the terminal, Codex draws it
  with fewer empty rows at the new size. The menu can be read before that drawing,
  so the request can get a second ID. An answer to the first ID then sends no key.
  Refer to `CONV-333`.
- A program in the alternate screen hides the main screen. A size change in this
  time follows the library.

## Verification

Run `cargo nextest run -p horizon-core -- terminal::lower` and
`cargo nextest run -p horizon-ui -- resize_budget`.

| Check | Expected result | Test |
| --- | --- | --- |
| Real output of Claude Code | The answer has each row one time at each size. | `a_real_answer_stays_whole_at_each_size` |
| The fault is in the recordings | The library alone loses two rows each time. | `the_library_alone_loses_rows_of_each_recording` |
| Real output while a person drags the panel | Each row stays, also the message of the person. | `a_real_drag_keeps_each_row_and_the_message_of_the_person` |
| The fault is in this recording | The library alone loses the message. | `the_library_alone_loses_the_message_in_a_real_drag` |
| Drag of the panel, with a drawing at each size or only at the end | Each row stays, and the Conversation view shows the message one time. | `a_drag_of_the_panel_keeps_a_message_of_the_person`, `the_library_alone_loses_the_message_when_the_panel_gets_lower` |
| Real output while a person drags the panel fast | No row is lost or doubled. | `a_real_fast_drag_loses_and_doubles_no_row` |
| The fault is in this recording | Without the wait, each drag doubles one row. | `a_frame_that_is_higher_than_the_grid_doubles_a_row_of_a_real_drag` |
| Wait before the terminal gets lower | The terminal keeps its size, and then gets the newest one. The size at the end of a drag still goes to the program at once. | `a_lower_grid_waits_and_then_gets_its_size`, `only_the_newest_size_counts`, `a_size_that_waited_goes_to_the_program_as_it_was_asked` |
| Higher, narrower only, no text below the cursor, alternate screen | The change does not wait. | `no_other_size_waits` |
| Panel that waits | It asks for one more picture. | `a_grid_that_must_wait_asks_for_another_frame` |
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
| Approval menu | The menu has buttons before the program draws again, and an equal drawing keeps the ID. Another drawing gives a second ID. | `sync_title_permission_first_id_is_the_only_one_of_a_drawn_panel`, `sync_title_permission_first_id_ends_when_the_drawing_at_the_new_size_has_other_text` |
| Approval menu that the terminal cuts | The menu has no buttons until the program draws again, and the request has one ID. | `sync_title_permission_first_id_is_the_only_one_when_the_menu_is_cut_until_the_redraw` |
| Answer to the first ID after the second one | No key goes to the terminal. | `an_answer_to_the_first_id_of_a_menu_with_a_second_id_sends_no_key` |
| Lower terminal after a clear | The line of the clear and each row below it stay. | `a_lower_terminal_after_a_clear_keeps_the_mark_and_the_rows_below_it` |
| Live panel | The answer is whole after the panel gets lower. | `CV-337` in [conversation-view.md](../testing/procedures/conversation-view.md) |
