//! A new size of a terminal whose history has the mark of a clear.

use alacritty_terminal::grid::{Dimensions, Row, Scroll};
use alacritty_terminal::term::Term;

use super::ClearMark;
use super::keep::{is_mark_row, line};

/// Give `term` the size `size`, and leave `mark` and the rows above it in the history.
///
/// A terminal that gets more rows takes them back from its history. But Claude Code knows only its rows since the
/// clear. It erases the whole screen after a new size and draws these rows from the top, so it would erase each older
/// row in view. Thus the rows below the newest mark go to the top of the screen, and the blank rows are below them.
///
/// In the alternate screen, the main screen is out of reach. A mark that comes into view behind it goes back to the
/// history at the next size in the main screen.
pub(in crate::terminal) fn resize_below_mark<T, S: Dimensions>(term: &mut Term<T>, size: S, mark: &ClearMark) {
    let offset_before = term.grid().display_offset();
    let added = size.screen_lines().saturating_sub(term.screen_lines());
    let pulled = added.min(term.grid().history_size());
    term.resize(size);

    let rows = term.screen_lines();
    let Some(newest) = (0..rows).rposition(|row| is_mark_row(&term.grid()[line(row)], mark)) else {
        return;
    };
    let above = newest + 1;
    // A program that works above the mark draws on these rows itself.
    if term.grid().cursor.point.line < line(above) {
        return;
    }

    let screen = line(0)..line(rows);
    let up = line(above).0;
    term.selection = term
        .selection
        .take()
        .and_then(|selection| selection.rotate(term, &screen, up));
    let columns = term.columns();
    let grid = term.grid_mut();
    grid.scroll_up(&screen, above);
    for row in rows - above..rows {
        grid[line(row)] = Row::new(columns);
    }
    grid.cursor.point.line -= above;
    grid.saved_cursor.point.line = line(0).max(grid.saved_cursor.point.line - above);

    // The engine takes a person who scrolled up by less than the new rows to the end. The rows in view stay instead.
    if offset_before > 0 && grid.display_offset() == 0 {
        let offset = (offset_before + above).saturating_sub(pulled);
        grid.scroll_display(Scroll::Delta(line(offset).0));
    }
}
