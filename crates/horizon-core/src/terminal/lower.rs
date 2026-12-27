//! A lower terminal keeps the rows that stood on its screen.

use alacritty_terminal::grid::{Dimensions, GridCell as _};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};

use super::TerminalDimensions;

/// Give `term` the size `size`, and put the rows that no longer fit into the history.
///
/// A terminal that gets lower keeps the rows down to its cursor and cuts the rows below it, also when they have text. An
/// agent program that draws its field below the cursor then loses rows of its answer: it draws the field again at the
/// end of the lower screen and counts the rows above it as rows of the history. So rows leave at the top until the last
/// row with text fits.
///
/// Nothing changes in the alternate screen, which has no history, and in a terminal with no text below its cursor.
pub(super) fn resize_keeping_rows<T, S: Dimensions>(term: &mut Term<T>, size: S) {
    let (new_rows, cols) = (size.screen_lines(), size.columns());
    let mut leaving = rows_to_leave(term, new_rows);
    if leaving > 0 && cols < term.columns() {
        if wraps_move_enough(term, new_rows, cols, leaving) {
            term.resize(size);
            return;
        }
        // The wraps move rows out at the top too, so they come first, and only the other rows follow.
        let rows = term.screen_lines();
        let wrapped = (0..rows)
            .find(|out| *out >= wraps(term, *out..rows, cols))
            .unwrap_or(rows);
        term.resize(TerminalDimensions { rows, cols });
        leaving = leaving.saturating_sub(wrapped);
    }
    lower(term, new_rows, leaving);
    term.resize(size);
}

/// Whether a terminal of `rows` rows puts rows into the history that the terminal library alone would cut.
pub(super) fn moves_rows<T>(term: &Term<T>, rows: usize) -> bool {
    rows_to_leave(term, rows) > 0
}

/// The number of rows that leave the screen at the top in a terminal of `rows` rows.
///
/// The one row more than the text needs is the row that Claude Code leaves blank below its last row. Without it the
/// program and the terminal differ by one row, and that row is lost.
fn rows_to_leave<T>(term: &Term<T>, rows: usize) -> usize {
    let old = term.screen_lines();
    if rows >= old || term.mode().contains(TermMode::ALT_SCREEN) {
        return 0;
    }
    let cursor = cursor_row(term);
    let last = (cursor + 1..old).rfind(|row| !term.grid()[line(*row)].is_clear());
    last.map_or(0, |last| (last + 2).saturating_sub(rows).min(old - rows).min(cursor))
}

/// Whether the terminal alone already moves `leaving` rows out, with the wraps of `rows` rows of `cols` columns.
fn wraps_move_enough<T>(term: &Term<T>, rows: usize, cols: usize, leaving: usize) -> bool {
    let top = (cursor_row(term) + 1).saturating_sub(rows);
    top + wraps(term, top..top + rows, cols) >= leaving
}

/// The number of rows that the lines in `rows` of the screen get more in a terminal of `cols` columns.
fn wraps<T>(term: &Term<T>, rows: std::ops::Range<usize>, cols: usize) -> usize {
    let (before, end) = (rows.len(), rows.end);
    let (mut after, mut cells) = (0, 0);
    for row in rows {
        let content = &term.grid()[line(row)];
        let wrapped = content[Column(term.columns() - 1)].flags.contains(Flags::WRAPLINE);
        cells += content[..]
            .iter()
            .rposition(|cell| !cell.is_empty())
            .map_or(0, |last| last + 1);
        if !wrapped || row + 1 == end {
            after += cells.div_ceil(cols).max(1);
            cells = 0;
        }
    }
    after.saturating_sub(before)
}

/// Make the terminal lower, with at least `leaving` rows into the history.
///
/// The terminal moves the rows that do not fit above its cursor. So the cursor goes down for the change, and the
/// selection and the view of a person who scrolled up follow the rows as in each other change.
fn lower<T>(term: &mut Term<T>, rows: usize, leaving: usize) {
    let cursor = cursor_row(term);
    let leaving = leaving.min(cursor);
    if leaving == 0 || leaving + rows <= cursor + 1 {
        return;
    }
    let cols = term.columns();
    let grid = term.grid_mut();
    grid.cursor.point.line = line(leaving + rows - 1);
    grid.saved_cursor.point.line = line(0).max(grid.saved_cursor.point.line - leaving);
    term.resize(TerminalDimensions { rows, cols });
    term.grid_mut().cursor.point.line = line(cursor - leaving);
}

fn cursor_row<T>(term: &Term<T>) -> usize {
    usize::try_from(term.grid().cursor.point.line.0).unwrap_or(0)
}

fn line(row: usize) -> Line {
    Line(i32::try_from(row).unwrap_or(i32::MAX))
}

#[cfg(test)]
mod tests;
