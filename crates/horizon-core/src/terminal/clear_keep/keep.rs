//! The copy of the rows in view.

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};

use super::ClearMark;

/// Put the filled rows in view and `mark` at the end of the history. The screen is the same before and after: each cell,
/// the cursor, the modes and the scroll region.
///
/// The rows in view move into the history and a copy of them takes their place. So a line that began in the history
/// stays one line there, and what counts lines by their storage follows them. The blank rows below the last filled row
/// do not move. The alternate screen has no history, so nothing changes there.
pub(super) fn keep_view<T>(term: &mut Term<T>, mark: &ClearMark) {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    let rows = term.screen_lines();
    let view: Vec<Row<Cell>> = (0..rows).map(|row| term.grid()[line(row)].clone()).collect();
    let filled = view.iter().rposition(|row| !row.is_clear()).map_or(0, |last| last + 1);
    let offset_before = term.grid().display_offset();

    let marks = mark_rows(mark, term.columns());
    mark.set_written();
    move_selection(term, filled, filled + marks.len());
    let grid = term.grid_mut();
    let screen = line(0)..line(rows);
    if let Some(last) = filled.checked_sub(1) {
        // The copy in view has the end of a line that wraps. In the history the mark ends the line.
        if let Some(cell) = grid[line(last)].last_mut() {
            cell.flags.remove(Flags::WRAPLINE);
        }
        grid.scroll_up(&screen, filled);
    }
    for row in marks {
        grid[line(0)] = row;
        grid.scroll_up(&screen, 1);
    }
    for (row, kept) in view.into_iter().enumerate() {
        grid[line(row)] = kept;
    }

    // A view that is scrolled up follows its rows, and the cursor of the vi mode stays on the row that it is on.
    let followed = term.grid().display_offset() - offset_before;
    term.vi_mode_cursor.point.line -= followed;
}

/// A selection follows its rows `up` into the history. One that ends in the blank rows below them has no row to follow.
fn move_selection<T>(term: &mut Term<T>, filled: usize, up: usize) {
    let Some(selection) = term.selection.take() else {
        return;
    };
    let ends_in_rows = selection
        .to_range(term)
        .is_some_and(|range| range.end.line < line(filled));
    if ends_in_rows {
        let screen = line(0)..line(term.screen_lines());
        term.selection = selection.rotate(term, &screen, line(up).0);
    }
}

/// The rows of the mark. A terminal that is narrower than the text has one line of more rows, as for each other text.
fn mark_rows(mark: &ClearMark, columns: usize) -> Vec<Row<Cell>> {
    let link = Hyperlink::new(None::<String>, mark.link().to_owned());
    let text: Vec<char> = ClearMark::TEXT.chars().collect();
    let mut rows: Vec<Row<Cell>> = Vec::new();
    for part in text.chunks(columns) {
        if let Some(cell) = rows.last_mut().and_then(|above| above.last_mut()) {
            cell.flags.insert(Flags::WRAPLINE);
        }
        let mut row = Row::<Cell>::new(columns);
        for (cell, character) in row[..].iter_mut().zip(part) {
            cell.c = *character;
            cell.set_hyperlink(Some(link.clone()));
        }
        rows.push(row);
    }
    rows
}

/// Whether `row` is a row of `mark`. Each row of it starts with its text, at each width of the terminal.
pub(super) fn is_mark_row(row: &Row<Cell>, mark: &ClearMark) -> bool {
    row[..]
        .first()
        .and_then(Cell::hyperlink)
        .is_some_and(|link| link.uri() == mark.link())
}

pub(super) fn line(row: usize) -> Line {
    Line(i32::try_from(row).unwrap_or(i32::MAX))
}
