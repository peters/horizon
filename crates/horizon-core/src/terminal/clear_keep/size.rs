//! A new size of a terminal whose history has the mark of a clear.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Row, Scroll};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Handler, KeyboardModes, KeyboardModesApplyBehavior};

use super::ClearMark;
use super::keep::{is_mark_row, line};
use crate::terminal::TerminalDimensions;
use crate::terminal::lower::resize_keeping_rows;

/// Give `term` the size `size`, and leave `mark` and the rows above it in the history.
///
/// A terminal that gets more rows takes them back from its history. But Claude Code knows only its rows since the
/// clear. It erases the whole screen after a new size and draws these rows from the top, so it would erase each older
/// row in view. Thus the rows below the newest mark go to the top of the screen, and the blank rows are below them.
///
/// The main screen gets the new size also while the program shows the alternate screen, so the same is true there.
pub(in crate::terminal) fn resize_below_mark<T: EventListener>(
    term: &mut Term<T>,
    size: TerminalDimensions,
    mark: &ClearMark,
) {
    let offset_before = term.grid().display_offset();
    let added = size.screen_lines().saturating_sub(term.screen_lines());
    let pulled = added.min(term.grid().history_size());
    resize_keeping_rows(term, size);
    if !mark.is_written() {
        return;
    }
    if term.mode().contains(TermMode::ALT_SCREEN) {
        on_main_screen(term, |term| {
            move_mark_out_of_view(term, mark);
        });
        return;
    }

    let above = move_mark_out_of_view(term, mark);
    if above == 0 {
        return;
    }
    let grid = term.grid_mut();
    // The engine takes a person who scrolled up by less than the new rows to the end. The rows in view stay instead.
    if offset_before > 0 && grid.display_offset() == 0 {
        let offset = (offset_before + above).saturating_sub(pulled);
        grid.scroll_display(Scroll::Delta(line(offset).0));
    }
    let top = line(0) - grid.display_offset();
    let cursor = &mut term.vi_mode_cursor.point.line;
    *cursor = top.max(*cursor - above);
}

/// Move the newest mark in view and all rows above it into the history, and return the number of these rows.
fn move_mark_out_of_view<T>(term: &mut Term<T>, mark: &ClearMark) -> usize {
    let rows = term.screen_lines();
    let newest = (0..rows).rposition(|row| is_mark_row(&term.grid()[line(row)], mark));
    let above = newest.map_or(0, |newest| newest + 1);
    if above == 0 {
        return 0;
    }

    let screen = line(0)..line(rows);
    let selection = term.selection.take();
    term.selection = selection.and_then(|selection| selection.rotate(term, &screen, line(above).0));
    let columns = term.columns();
    let grid = term.grid_mut();
    grid.scroll_up(&screen, above);
    for row in rows - above..rows {
        grid[line(row)] = Row::new(columns);
    }
    for cursor in [&mut grid.cursor, &mut grid.saved_cursor] {
        cursor.point.line = line(0).max(cursor.point.line - above);
    }
    above
}

/// Do `change` on the main screen of a program that shows the alternate screen.
///
/// The engine gives access to the screen of now only. A change between the two erases the alternate screen, ends the
/// selection and takes the keyboard mode from the stack, so these come back after it.
fn on_main_screen<T: EventListener>(term: &mut Term<T>, change: impl FnOnce(&mut Term<T>)) {
    let alternate = term.grid().clone();
    let selection = term.selection.take();
    let modes = *term.mode();
    term.swap_alt();
    change(term);
    term.swap_alt();
    *term.grid_mut() = alternate;
    term.selection = selection;
    let keyboard: KeyboardModes = KeyboardModes::all()
        .iter()
        .filter(|mode| modes.contains((*mode).into()))
        .collect();
    Handler::set_keyboard_mode(term, keyboard, KeyboardModesApplyBehavior::Replace);
}
