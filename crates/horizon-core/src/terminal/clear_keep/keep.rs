//! The copy of the rows in view.

use alacritty_terminal::grid::{Dimensions, GridCell, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};

use super::ClearMark;

/// Put the filled rows in view and `mark` at the end of the history. The screen is the same before and after: each cell,
/// the cursor, the modes and the scroll region.
///
/// The rows in view move into the history and a copy of them takes their place. So a line that began in the history
/// stays one line there, and what counts lines by their storage follows them. The blank rows below the last filled row
/// do not move. The alternate screen has no history, so nothing changes there.
///
/// One row gets no copy: the mark of a clear before, which a terminal that got more rows has in view again. The program
/// did not write it, and one clear has one mark. So its place in view is blank.
pub(super) fn keep_view<T>(term: &mut Term<T>, mark: &ClearMark) {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    let rows = term.screen_lines();
    let view: Vec<Row<Cell>> = (0..rows).map(|row| term.grid()[line(row)].clone()).collect();
    let filled = view.iter().rposition(|row| !row.is_clear()).map_or(0, |last| last + 1);
    let offset_before = term.grid().display_offset();

    move_selection(term, filled);
    let columns = term.columns();
    let grid = term.grid_mut();
    let screen = line(0)..line(rows);
    if let Some(last) = filled.checked_sub(1) {
        // The copy in view has the end of a line that wraps. In the history the mark ends the line.
        if let Some(cell) = grid[line(last)].last_mut() {
            cell.flags.remove(Flags::WRAPLINE);
        }
        grid.scroll_up(&screen, filled);
    }
    grid[line(0)] = mark_row(mark, columns);
    grid.scroll_up(&screen, 1);
    for (row, kept) in view.into_iter().enumerate() {
        grid[line(row)] = if is_mark_row(&kept, mark) {
            Row::new(columns)
        } else {
            kept
        };
    }

    // A view that is scrolled up follows its rows, and the cursor of the vi mode stays on the row that it is on.
    let followed = term.grid().display_offset() - offset_before;
    term.vi_mode_cursor.point.line -= followed;
}

/// A selection follows its rows into the history. One that ends in the blank rows below them has no row to follow.
fn move_selection<T>(term: &mut Term<T>, filled: usize) {
    let Some(selection) = term.selection.take() else {
        return;
    };
    let ends_in_rows = selection
        .to_range(term)
        .is_some_and(|range| range.end.line < line(filled));
    if ends_in_rows {
        let screen = line(0)..line(term.screen_lines());
        let up = i32::try_from(filled + 1).unwrap_or(i32::MAX);
        term.selection = selection.rotate(term, &screen, up);
    }
}

fn mark_row(mark: &ClearMark, columns: usize) -> Row<Cell> {
    let link = Hyperlink::new(None::<String>, mark.link().to_owned());
    let mut row = Row::<Cell>::new(columns);
    for (column, character) in ClearMark::TEXT.chars().enumerate().take(columns) {
        let cell = &mut row[Column(column)];
        cell.c = character;
        cell.set_hyperlink(Some(link.clone()));
    }
    row
}

/// Whether `row` has text of `mark` and nothing else. Output of the program over a part of it makes it a row of the
/// program.
pub(super) fn is_mark_row(row: &Row<Cell>, mark: &ClearMark) -> bool {
    let is_linked = |cell: &Cell| cell.hyperlink().is_some_and(|link| link.uri() == mark.link());
    row[..].iter().any(is_linked) && row[..].iter().all(|cell| cell.is_empty() || is_linked(cell))
}

pub(super) fn line(row: usize) -> Line {
    Line(i32::try_from(row).unwrap_or(i32::MAX))
}
