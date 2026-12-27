# Claude panel rendering and scrollback

A Claude panel runs Claude Code in the normal screen buffer. Horizon sets
`CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1` for `PanelKind::Claude` in
`crates/horizon-core/src/panel/spawn.rs`. The test
`claude_uses_horizon_native_scrollback` holds this behavior. A Codex panel and a
shell panel do not get the variable.

Horizon makes this choice so that the panel history, the scrollbar, the history
meter and the board search work on the conversation. An application in the
alternate screen has no host scrollback. Its content is not in the panel history
and the board search cannot find it.

## What the choice costs

The alternate screen is the default of Claude Code. The inline renderer of
Claude Code is the mode with a known defect: a redraw after a width change
leaves a copy of the old frame in the scrollback. The renderer moves the cursor
up by the number of logical lines that it wrote. It does not count the rows that
these lines occupy after a reflow. The terminal limits the cursor movement at
the top of the viewport, so the erase does not reach the rows that moved into
the history. The application writes a new frame below them.

This defect is in Claude Code, not in Horizon. The repository
[anthropics/claude-code](https://github.com/anthropics/claude-code) has more
than one open issue for it. Issue
[84247](https://github.com/anthropics/claude-code/issues/84247) is the most
recent one.

## Measured behavior

Measurements on Claude Code 2.1.319 in a 100 x 30 terminal, with an answer of 60
lines:

| Condition | Duplicated lines | Maximum copies |
|---|---|---|
| No resize | 0 of 60 | 1 |
| Drag resize, 20 steps from 100 to 60 columns | 31 of 60 | 4 |

A resize is the only trigger. An answer that is higher than the panel does not
duplicate its lines without a resize, because Claude Code writes a completed
message one time.

A width increase does not duplicate lines. A width decrease does.

A height decrease lost lines before Horizon moved them into the history. Refer
to [A lower terminal keeps its rows](terminal-lower.md).

## Options that do not work

Two repairs were measured and discarded. Record them here, because each one
looks correct before measurement.

**Lockstep resize.** Hold the grid at the old geometry until the debounced PTY
resize sends the new one, so that a drag reflows one time for each debounce tick
instead of one time for each frame. This gives no improvement: 6 maximum copies
with the change and 6 without it. The count of copies follows the count of
redraws of the application, and Claude Code limits its own redraw rate. The
reflow rate of the grid does not control it.

**Duplicate removal on read.** Remove the repeated bands when Horizon reads the
scrollback. This does not reach the rendered history. The terminal widget reads
`display_iter` from the alacritty grid, and the scrollbar and the history meter
read `grid.total_lines()`. Only the board search and the cloud progress reader
use `Terminal::full_text_lines`. The field `Grid.raw` and the module
`storage` of `alacritty_terminal` 0.26 are private. The public API has
`clear_history` and `update_history` only, so there is no operation that removes
one band. A removal in `full_text_lines` would make the search count disagree
with the rows on the screen.

## The option that works

Do not send an intermediate geometry to the PTY while a drag is active. Send the
final geometry one time when the drag commits. The UI already has this commit
point: `commit_terminal_resize` in `crates/horizon-ui/src/app/panels/interaction.rs`
calls `resize_immediately`.

Measured with a proxy that models the renderer of Claude Code: 6 maximum copies
before the change and 2 after it, and 428 scrollback lines before and 151 after.
Two copies is the minimum, because the last redraw always leaves one band.

The cost is that the text does not reflow until the person releases the pointer.
Today it reflows one time for each debounce tick of 80 ms. This change was not
made, because the defect is small and the cost is visible at each drag.

## The overridden setting

`CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1` has a higher precedence than the key
`tui` in `~/.claude/settings.json`. A person who sets `"tui": "fullscreen"` gets
an inline Claude panel, and Horizon does not report the override. This is the
intended default, because a fullscreen panel loses the panel history, the
scrollbar and the board search. Keep the override in mind when a person asks why
the setting has no effect.

## Context: a clear erases the messages in view

At `/clear`, Claude Code erases the screen and draws a new one. It writes no
row to the history first. So the messages that are in view at that time are in
no history. The person loses up to one screen of text, and the newest text is
the text that goes. The history also has no sign of the clear.

Claude Code has two forms of this erase. The first form erases from the top of
the screen and draws the logo again. The second form erases from the message
field down, and the rows above the field stay on the screen.

Claude Code runs the `SessionEnd` hooks before the erase. A hook can answer with
`terminalSequence`, and Claude Code prints this text to its terminal. The erase
comes after it, usually in the next read of the terminal.

## Decision

Horizon keeps the rows in view at a clear of Claude Code, and writes one row
that proves the clear. All rules below are for Claude Code panels only. Codex and
all other programs keep their behavior.

### The marker

- The `SessionEnd` hook of Horizon answers with a marker when the reason is
  exactly `clear`. No other event and no other reason gives a marker. The marker
  is the title `HORIZON_CLEAR:` with the launch owner of the program, as
  `ESC ]2; ... BEL`.
- A lost event does not stop the marker. The hook answers also when the work
  ledger cannot take the event, and the ledger keeps its own rules for that.
- A slow disk does not stop the marker. Claude Code stops a hook that is late, and
  the clear comes all the same. The measured limit for the hooks of a plugin at
  the end of a session is 1.5 s with Claude Code 2.1.358. The `timeout` of the
  hook in the plugin does not increase it. So the hook of this event gives the
  ledger work to a second process of the same command. It waits at most 1 s for
  that process, and then it answers. A thread is not sufficient, because a
  process cannot end while one of its threads waits for the disk. The hook stops
  a late second process, because that process holds the lock of the record, and
  because the same session can be open again before a late event.
- Horizon does not set `CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS`, which increases
  this limit. A clear would then also wait longer for a hook that does not end.
- The marker is not a secret of high value. The launch owner stops an accidental
  match with other text. A program in the panel can print the marker itself, and
  then it gets a copy of its own rows and one line.
- The marker is not a title of the panel. Horizon hides a title only when its
  text is the full marker of this launch, and when the reader of the panel found
  the bytes of that marker. `alacritty_terminal` gives the same event for the
  title commands `ESC ]0;` and `ESC ]2;`, so its event alone is not sufficient.
- Other titles with these words stay. A person can give a session the name
  `HORIZON_CLEAR:test`, and the program then prints it in a title. Horizon shows
  that title and adds no row. A panel of another program shows each title.
- After Horizon attaches to a program that still runs, the work ledger gives the
  launch owner. A launch writes its owner there before the program starts, and a
  new launch replaces it. Horizon does not read the environment of a running
  program from the system. Without that record, a clear keeps no rows.

### The copy

- Horizon moves the filled rows of the screen into the history. It adds one row
  with the text `Conversation cleared` below them. Then it puts a copy of the rows
  back on the screen. The blank rows below the text do not move.
- The program sees no difference. The cells, the cursor, the saved cursor, the
  modes and the scroll region are the same before and after. For this reason,
  Horizon does not scroll the screen with bytes. Such a scroll gives a wrong
  screen when the program erases only from its field down.
- The original rows go into the history and the copy stays on the screen. So a
  line that started in the history stays one line, and each line keeps its ID. The
  marks of the person, a selection and a view that is scrolled up stay on their
  rows.
- The row that proves the clear has a link on each cell, `horizon-clear:` with a
  random value of this terminal. Horizon gives that value to no program. The
  text without that link, or with another link, is output of a program. Horizon
  opens no such link, so a click on the row does nothing.
- In a terminal that is narrower than the text, the proof is one line of more
  rows, as other long text. A wider terminal joins these rows again.
- The alternate screen has no history. A marker there changes nothing.

### A new size of the terminal

- The line of a clear and the rows above it stay in the history at each new size.
  A terminal that gets more rows takes them back from its history. A wider
  terminal can do the same when a line in view wraps. But Claude Code knows only
  its rows since the clear. After a new size it erases each row in view and draws
  its own rows from the top of the screen. So it would erase the line of the clear
  and the older rows, and no copy of them would stay.
- When the newest line of a clear comes into view, Horizon moves it and all rows
  above it back into the history. The rows below it go to the top of the screen,
  and the blank rows are below them. The cursor, the saved cursor, the cursor of
  the vi mode and a selection move with their rows. Each line keeps its ID.
- Horizon does this under the same lock as the new size, and before the program
  gets the size. So the program cannot draw between the two. After each new size,
  no line of a clear is in view. A program cannot take rows back from the history
  with its output, so a clear finds no line of an earlier clear in view.
- The main screen also gets a new size while a program shows the alternate
  screen, for example a menu. The rule is then the same for the main screen, and
  the program sees no difference: the alternate screen, its cursor, its modes and
  its selection stay as they are.
- A person who scrolled up keeps the first row in view. When the person scrolled
  up by less than the rows that came back, the view can go to the end.
- The rule is for the rows above a clear only. A terminal without a clear, and a
  terminal of another program, get each new size as before.
- An away device gets the rows of the home after each new size, so the rule is in
  the home only.

### The place in the output

- The copy runs exactly between the last byte of the marker and the next byte.
  One read of the terminal can have bytes on both sides, and two reads can split
  the marker.
- The event loop of `alacritty_terminal` parses all bytes of a read together.
  So the reader of the panel stops the output at the end of the marker. It keeps
  the bytes after the marker until the copy is done. A socket pair wakes the event
  loop, because the program can be silent after the marker.
  [The pin record](alacritty-terminal-pin.md) names the properties of the event
  loop that this needs.
- The copy runs only when the parser reported the title of the marker. In a
  synchronized update the parser holds the title back. Then all bytes go through
  and there is no copy. No timer is necessary.
- The copy runs on the thread of the event loop. The UI thread does not wait for
  it. A program without a marker costs one search for the escape byte, and no
  memory.
- The saved output of a panel holder goes through the same steps, so a restored
  panel has the same grid as before.

### Limits

- When the hook has no answer after 1.5 s, there is no marker. This can occur on a
  very busy computer. The clear then loses the rows in view as before, and there
  is no line. The last message and its answer also go out of the Conversation
  view.
- A marker of another launch is a usual title. The panel shows it until the next
  title of the program.
- The history gets the screen as it is. The `/clear` command, the empty field and
  the rows below it are above the line.
- A message that waits in the queue at the clear shows two times, because Claude
  Code draws it again.
- When a person scrolls up in the main screen by a few rows and the terminal then
  gets more rows during the alternate screen, the main screen can be at its end
  after the alternate screen.
- The rows below the newest clear are usual history. The
  [rule for a lower terminal](terminal-lower.md) keeps them in the main screen.
  When a terminal gets lower during the alternate screen, some of them can be
  lost, the same as in a terminal without a clear.
- A panel without a holder that opens again after a restart replays its text
  only. It keeps no rows at the markers in that text.
- When a restored panel gets the first part of a marker from the holder and the
  rest as new output, it finds no marker.
- An older Horizon that shows a program with this marker has the marker as its
  title until the next title.

## Verification

Run the commands on Linux and macOS. `CV-336` in
[the conversation procedure](../testing/procedures/conversation-view.md) checks a
real Claude Code.

| Rule | Normal case | Failure or boundary case |
|---|---|---|
| The program sees no difference | `the_history_gets_the_filled_rows_and_the_mark_and_the_screen_stays`: the history grows by the filled rows and one row, and the screen is equal cell by cell. | `a_program_sees_no_difference` gives random output before and after the copy. `the_screen_after_each_recording_is_the_screen_without_the_marks` uses output of Claude Code with a second clear, an empty session, a narrow terminal, a clear from the queue and a clear that a person stopped. |
| The rows stay | `each_clear_has_one_mark_below_the_screen_that_it_cleared` and `an_answer_that_is_longer_than_the_screen_stays_whole`: all 320 numbered rows are there one time. | `a_history_with_less_room_drops_its_oldest_rows` and `a_clear_on_the_alternate_screen_keeps_nothing`. |
| The rows of the history keep their identity | `each_line_keeps_its_id_when_its_row_goes_into_the_history`, `a_mark_of_the_person_stays_on_the_line_that_it_marks`, `a_person_who_scrolled_up_keeps_the_same_rows` and `a_selection_keeps_its_text`. | `the_mark_is_a_line_of_its_own_below_a_row_that_wrapped`, `the_mark_stays_one_line_through_each_width_and_height` and `a_clear_in_a_narrow_terminal_has_one_line_in_each_width`. |
| One clear has one line | `each_clear_has_one_mark_below_the_screen_that_it_cleared`. | `an_empty_screen_gives_only_a_mark` at five widths, and `a_size_at_any_time_after_a_clear_keeps_the_history_of_each_recording`: after each of six sizes at each place, there is one line for each clear and none is in view. |
| A new size keeps the clear in the history | `no_size_of_a_real_session_takes_a_row_or_a_mark_from_the_history` uses output of Claude Code from two sessions: 10 sizes with three clears, and one row that goes away at the clear and comes back with the next message. `one_row_more_or_less_keeps_the_conversation_of_a_large_panel` goes on with ten more sizes from 32 to 40 rows. `a_new_size_of_a_live_panel_leaves_the_clear_in_the_history` does it with a program that runs. | `no_size_takes_a_row_or_a_mark_from_the_history` gives random sizes, messages, menus and clears. `a_size_at_any_time_after_a_clear_keeps_the_history_of_each_recording`, `a_full_history_keeps_the_mark_at_a_new_height` and `a_paragraph_above_the_mark_stays_whole`. |
| A new size during the alternate screen | `a_new_size_during_a_menu_leaves_the_clear_in_the_history` and `each_line_keeps_its_id_when_a_menu_gets_a_new_size`. | `a_menu_sees_no_difference_at_a_new_size` compares the alternate screen with a terminal without a clear. `a_terminal_without_a_clear_has_no_other_rows_at_a_new_size` compares each size with the engine alone. |
| A new size keeps the place of the person | `the_rows_since_the_clear_go_to_the_top_of_a_higher_terminal`, `a_person_who_scrolled_up_keeps_the_first_row_at_a_new_height`, `a_selection_keeps_its_text_at_a_new_height`, `each_line_keeps_its_id_at_a_new_height`, `the_cursor_of_the_vi_mode_stays_on_its_row_at_a_new_height` and `a_mark_of_the_person_stays_on_its_line_at_a_new_height`. | `a_new_size_after_a_clear_keeps_the_reading_place_and_the_pages_above_it`: the loaded pages of the Conversation view stay, also when a menu is open. `a_wider_terminal_that_joins_rows_has_each_cursor_on_its_screen`. |
| The marker comes in time | `only_a_clear_of_claude_code_gives_its_terminal_a_marker`. | `a_clear_gives_the_marker_when_the_ledger_takes_no_event` and `a_clear_gives_the_marker_in_time_when_the_ledger_does_not_answer`: no process of the hook stays. |
| Only the marker is no title | `the_panel_shows_no_title_of_a_marker`. | `a_title_with_the_words_of_a_marker_is_a_title`, `a_program_of_another_kind_keeps_each_title`, `a_replay_that_ends_in_an_update_leaves_no_marker_open` and `a_marker_that_cannot_stop_the_output_is_still_a_marker`. |
| Only Horizon writes the proof | `only_the_row_with_the_link_of_this_terminal_is_a_clear` and `a_loaded_page_knows_the_row_that_proves_a_clear`. | The same test has the text without a link, with the link of another terminal and with more text: no clear. `a_click_on_the_row_that_proves_a_clear_does_nothing`. |
| The exact place | `bytes_on_both_sides_of_the_marker_in_one_read_go_to_both_sides_of_the_clear`. | `a_marker_that_is_split_at_any_byte_is_found`, `a_lock_that_the_loop_does_not_get_at_once_changes_nothing` and `many_readers_of_the_grid_lose_no_byte_and_no_clear`. |
| All output goes through | `a_long_output_arrives_whole_with_markers_in_it`. | `the_end_of_the_program_leaves_no_byte_and_no_action_behind`, `the_last_read_gives_the_kept_bytes_and_the_output_after_them`, `a_program_that_ends_before_the_action_of_its_marker_gets_it_and_loses_no_output`, `a_marker_in_a_synchronized_update_goes_through_without_a_clear` and `an_update_that_the_program_never_ends_still_shows_its_text`. |
| Only this program | `only_a_clear_of_claude_code_gives_its_terminal_a_marker`. | `output_without_the_marker_of_this_launch_gives_no_clear` and `a_program_of_another_kind_gets_no_clear`. |
| A program that still runs | `a_reattached_claude_code_panel_keeps_the_rows_of_each_clear` and `the_saved_output_of_a_program_gives_the_grid_of_its_live_output`. | `only_a_reattached_claude_code_panel_gets_the_launch_of_its_program`: Codex and a panel without a record get no launch owner. |
| An away device | `sync_an_away_device_gets_the_kept_rows_and_the_mark`: only the new rows go out, and the epoch stays. `sync_an_away_device_has_the_same_rows_at_a_new_height` and `sync_an_away_device_has_the_same_rows_when_a_menu_gets_a_new_size`. | The away device refuses a click on the row with the same rule: `a_click_on_the_row_that_proves_a_clear_does_nothing`. |

```sh
cargo nextest run -p horizon-pty-tap
cargo nextest run -p horizon-core -E 'test(clear_keep) + test(clear_line) + test(paging_interleaving) + test(spawn::holder)'
cargo nextest run -p horizon-ui -E 'binary(agent_work_hook) + test(open_target)'
```
