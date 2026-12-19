# Jump between submitted input lines in a terminal panel

## Context

A long terminal session holds many lines of output between each prompt. A user
must press `Shift+PageUp` many times to scroll back to an earlier command or
agent prompt.

Shell integration such as OSC 133 marks prompts only when the shell sends those
escape sequences. The terminal library (`alacritty_terminal`) does not report
OSC 133 sequences, and agent programs do not emit them.

## Decision

- `Terminal` keeps an in-memory list of input-line marks in
  `crates/horizon-core/src/terminal/line_marks.rs`.
- When `Terminal::write_input_as` writes local PTY input that ends with `\r` or
  `\n`, Horizon records a mark on the first row of the logical line at the
  cursor. Horizon adds a mark only if at least one byte other than `\r` or `\n`
  was written since the previous mark, and only outside the alternate screen.
  A bracketed paste ends with `ESC [ 201 ~`, so it adds no mark.
- Horizon tracks scrollback movement with a probe on the newest history row
  (pointer token and content hash) and updates mark positions on row-only resize
  and column-reflow resize under one terminal lock. While the panel has no
  history, the probe is the pointer token of the top screen row, because the
  text of a screen row can change. If the probe is not found, Horizon removes
  all marks of the panel.
- Two local terminal chords step through marks: `Ctrl+Shift+PageUp` jumps to an
  older mark and `Ctrl+Shift+PageDown` jumps to a newer mark (or to the bottom
  after the newest mark). macOS uses the same chords with the Control key.
  `Cmd+Shift+PageUp` and `Cmd+Shift+PageDown` on macOS scroll one page, as
  before this change.
- After a jump, the terminal widget paints an accent band over the target row
  that fades over 0.9 s, and paints 2 px marks on the vertical scrollbar. A mark
  has the position of its line in the stored lines, which is the range of the
  scrollbar thumb. Panels
  with no marks paint nothing on the scrollbar and request no extra frame.

Reason: Horizon already owns the bytes that it writes to the local PTY. This
write path works in every local shell and agent panel with no shell integration,
no screen parser and no OSC parser.

Limits:

- Marks stay in memory. Horizon does not save them, so a panel restart or a
  Horizon restart loses them.
- A program that clears the scrollback (`CSI 3 J`), as some agent programs do
  when the width changes, removes all marks of the panel.
- While the panel has no history, the probe identifies the top screen row by its
  pointer token only. A program that moves this row, for example with a reverse
  index on the top row, removes all marks of the panel. The token is an address
  and not a proof of identity: marks can stay after a clear only if the row
  storage makes a full rotation between two syncs.
- A resize inside the alternate screen removes the marks because the primary grid
  is not reachable during that resize.
- A mirror panel has no local write path, so it has no marks.
- Horizon does not read OSC 133 sequences because `alacritty_terminal` does not
  report them.
- The mark list holds at most 512 marks; older marks drop when the list is full.

## Verification

| Check | Expected result | Test |
| --- | --- | --- |
| Scroll into history | A mark stays on its line as output scrolls it into history. | `mark_follows_line_into_history` |
| Scrollback limit | A mark past the scrollback limit drops; newer marks stay valid. | `scrollback_limit_drops_oldest_mark_and_keeps_newer_marks` |
| Burst overflow | More rows than history plus screen between two syncs clear marks. | `overflow_between_two_syncs_clears_marks` |
| Clear scrollback | `CSI 3 J` drops all marks. | `csi_3_j_clears_marks_in_history` |
| Clear with no history | `clear` (`CSI 2 J` then `CSI 3 J`) in a panel with no history drops all marks, with and without new output before the next sync. A later command gets a new mark. | `clear_with_empty_history_drops_marks` |
| Row-only resize | Grow and shrink keep marks on their text lines. | `rows_only_resize_keeps_marks_on_their_text_line` |
| Column reflow | Narrower and wider resizes keep marks on the first row of each logical line. | `column_resize_keeps_marks_on_first_row_of_logical_line` |
| Alternate screen | Enter adds no mark; leave without resize keeps marks; resize inside clears marks. | `alternate_screen_rules` |
| Input filter | Bare Enter adds no duplicate mark; text then Enter adds one; bracketed paste adds none. | `input_filtering_for_bare_enter_text_and_bracketed_paste` |
| Step older and newer | `Older` stops at the oldest mark; `Newer` walks down and returns `Bottom`; empty returns `None`. | `step_line_mark_walks_older_newer_and_bottom` |
| Local chords | `Ctrl+Shift+PageUp` and `Ctrl+Shift+PageDown` map to `JumpToInputLine`; `Shift+PageUp` stays page scroll. | `input_line_jump_chords_use_ctrl_shift_page_keys` |
| macOS Command key | `Cmd+Shift+PageUp` and `Cmd+Shift+PageDown` stay page scroll. | `macos_command_shift_page_keys_keep_the_page_scroll` |
| Scrollbar ticks and fade | Ticks map bottom and top rows, merge on one pixel row, and highlight alpha fades to `None` at 0.9 s. | `scrollbar_ticks_map_bottom_top_and_merge_same_pixel_row`, `highlight_alpha_fades_out_and_stops_at_duration`, `mark_viewport_row_accounts_for_display_offset` |
| End-to-end desktop flow | Jumps, highlight, scrollbar marks, resize, full-screen program and restart work as specified. | [terminal-input-marks.md](../testing/procedures/terminal-input-marks.md) |
