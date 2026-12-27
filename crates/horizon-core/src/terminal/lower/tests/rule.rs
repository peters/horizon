//! Which rows leave the screen of a lower terminal.

use alacritty_terminal::grid::{Dimensions as _, Row};
use alacritty_terminal::index::{Column, Line, Side};
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::cell::Cell;
use proptest::prelude::*;

use super::{BELOW_PROMPT, COLS, Program, ROWS, Resize, all_rows, numbered, plain, rows_of};
use crate::terminal::Terminal;

/// The rows from the top of the screen to the cursor.
fn cursor_row(terminal: &Terminal) -> usize {
    terminal.with_term_lock(|term| usize::try_from(term.grid().cursor.point.line.0).expect("a row of the screen"))
}

/// All cells, the cursors and the view.
fn everything(terminal: &Terminal) -> (Vec<Row<Cell>>, String) {
    terminal.with_term_lock(|term| {
        let grid = term.grid();
        let first = -i32::try_from(grid.history_size()).expect("a small history");
        let rows = i32::try_from(term.screen_lines()).expect("a small screen");
        let places = (&grid.cursor.point, &grid.saved_cursor.point, grid.display_offset());
        (
            (first..rows).map(|line| grid[Line(line)].clone()).collect(),
            format!("{places:?}"),
        )
    })
}

#[test]
fn a_lower_terminal_loses_and_doubles_no_row_of_an_answer() {
    for talk in [3, 9, 60] {
        for rows in 5..ROWS {
            let mut program = Program::new(ROWS, COLS, numbered(0..talk));
            let before = all_rows(&program.terminal);
            program.terminal.resize_test_grid(rows, COLS);
            assert_eq!(all_rows(&program.terminal), before, "{talk} rows, {rows} rows high");

            for (rows, cols) in [
                (rows, COLS),
                (ROWS, COLS),
                (rows, COLS),
                (rows - 1, COLS),
                (ROWS + 4, COLS),
            ] {
                program.resize(Resize::Keeping, rows, cols);
                assert_eq!(program.lost_and_doubled(), (0, 0), "{talk} rows, {rows} rows high");
            }
        }
    }
}

#[test]
fn the_library_alone_loses_the_rows_below_the_cursor() {
    let mut program = Program::new(ROWS, COLS, numbered(0..60));
    program.resize(Resize::Library, ROWS - 2, COLS);
    assert_eq!(program.lost_and_doubled(), (2, 0));
}

/// The cursor row is the row that the person works in, so it stays on the screen. Rows below it can then be lost, as with
/// the library alone.
#[test]
fn the_row_of_the_cursor_stays_on_the_screen() {
    for rows in 1..ROWS {
        let mut program = Program::new(ROWS, COLS, numbered(0..60));
        program.terminal.resize_test_grid(rows, COLS);
        let screen = rows_of(&program.terminal).1;
        assert_eq!(screen[cursor_row(&program.terminal)], ">", "{rows} rows high");
        let kept = usize::from(rows).min(BELOW_PROMPT + 1);
        let below = screen[cursor_row(&program.terminal)..]
            .iter()
            .filter(|row| !row.is_empty());
        assert_eq!(below.count(), kept, "{rows} rows high");
    }

    let mut top = plain(ROWS, COLS);
    top.feed_static_bytes(format!("{}\x1b[H", numbered(0..9).join("\r\n")).as_bytes());
    top.resize_test_grid(4, COLS);
    assert_eq!(rows_of(&top), (Vec::new(), numbered(0..4)));
}

#[test]
fn a_terminal_with_no_text_below_the_cursor_changes_as_the_library_does_it() {
    let shell = format!("{}\r\n$ ", numbered(0..30).join("\r\n"));
    let short = "row 0\r\n$ \r\n\r\n\r\n\x1b[2;3H";
    let full_screen = format!("shell\r\n$ \x1b[?1049h{}\x1b[2;2H", numbered(0..12).join("\r\n"));
    let field = Program::new(ROWS, COLS, numbered(0..60)).frame().join("\r\n") + "\x1b[4A";
    let same = [
        (shell.as_str(), vec![(5, COLS), (5, 20), (20, 20), (1, 90)]),
        (short, vec![(5, COLS), (2, 20), (1, COLS)]),
        (full_screen.as_str(), vec![(5, COLS), (5, 20), (30, 90)]),
        // A program has a field below its cursor, and the terminal does not get lower.
        (
            field.as_str(),
            vec![(ROWS, 30), (ROWS + 6, COLS), (ROWS + 6, 30), (ROWS, 90)],
        ),
    ];
    for (output, sizes) in same {
        for (rows, cols) in sizes {
            let [got, wanted] = [Resize::Keeping, Resize::Library].map(|how| {
                let mut terminal = plain(ROWS, COLS);
                terminal.feed_static_bytes(output.as_bytes());
                how.apply(&mut terminal, rows, cols);
                everything(&terminal)
            });
            assert!(got == wanted, "{rows} rows of {cols} cells: {got:?} and not {wanted:?}");
        }
    }
}

/// A change of the view makes the terminal lower and narrower at the same time.
#[test]
fn a_lower_and_narrower_terminal_loses_no_row_and_doubles_no_more_than_the_library() {
    for talk in [3, 9, 60] {
        for (rows, cols) in [
            (ROWS - 3, COLS - 3),
            (ROWS - 1, COLS - 10),
            (ROWS - 6, COLS - 3),
            (6, 21),
        ] {
            let [keeping, library] = [Resize::Keeping, Resize::Library].map(|how| {
                let mut program = Program::new(ROWS, COLS, numbered(0..talk));
                let mut counts = Vec::new();
                for _ in 0..3 {
                    program.resize(how, rows, cols);
                    counts.push(program.lost_and_doubled());
                    program.resize(how, ROWS, COLS);
                    counts.push(program.lost_and_doubled());
                }
                counts
            });
            let what = format!("{talk} rows, {rows} rows of {cols} cells: {keeping:?}, the library {library:?}");
            for (keeping, library) in keeping.iter().zip(&library) {
                assert_eq!(keeping.0, 0, "{what}");
                assert!(keeping.1 <= library.0 + library.1, "{what}");
            }
        }
    }
}

#[test]
fn a_lower_and_wider_terminal_loses_no_row() {
    for (rows, cols) in [(ROWS - 3, COLS + 7), (5, 90)] {
        let mut program = Program::new(ROWS, COLS, numbered(0..60));
        for _ in 0..3 {
            program.resize(Resize::Keeping, rows, cols);
            assert_eq!(program.lost_and_doubled().0, 0, "{rows} rows of {cols} cells");
            program.resize(Resize::Keeping, ROWS, cols);
            assert_eq!(program.lost_and_doubled().0, 0, "{ROWS} rows of {cols} cells");
        }
    }
}

/// A program with a menu below its field can close the menu at the new size. It then draws rows of its answer that the
/// terminal just moved into the history. The terminal cannot know this, so these rows are there two times. No row is lost.
#[test]
fn a_menu_that_closes_at_the_new_size_doubles_its_rows_and_loses_none() {
    let mut program = Program::new(ROWS, COLS, numbered(0..60));
    program.open_menu(2);
    assert_eq!(program.lost_and_doubled(), (0, 0));
    program.terminal.resize_test_grid(ROWS - 2, COLS);
    program.draw_again();
    assert_eq!(program.lost_and_doubled(), (0, 0), "the menu stays open");

    program.terminal.resize_test_grid(ROWS - 4, COLS);
    program.menu.clear();
    program.draw_again();
    assert_eq!(program.lost_and_doubled(), (0, 2));
}

#[test]
fn a_selection_the_saved_cursor_and_the_view_stay_on_their_rows() {
    // In a lower terminal than these, row 59 is in the history, where a saved cursor cannot go.
    for rows in 6..ROWS {
        let mut program = Program::new(ROWS, COLS, numbered(0..60));
        // The answer ends in row 6 of the screen, and row 59 is there.
        program.terminal.feed_static_bytes(b"\x1b7\x1b[7;1H\x1b7\x1b[9;3H");
        let row_of_saved = |terminal: &Terminal| {
            terminal.with_term_lock(|term| {
                let line = term.grid().saved_cursor.point.line;
                term.grid()[line][..].iter().map(|cell| cell.c).collect::<String>()
            })
        };
        let saved = row_of_saved(&program.terminal);
        assert!(saved.starts_with("row 59"), "{saved}");
        program
            .terminal
            .start_selection(SelectionType::Simple, 5, 0, Side::Left);
        program.terminal.update_selection(6, 5, Side::Right);
        assert_eq!(
            program.terminal.selection_to_string().as_deref(),
            Some("row 58\nrow 59")
        );
        let offset = 20;
        program.terminal.set_scrollback(offset);
        let first = program.terminal.viewport_text()[0].clone();

        program.terminal.resize_test_grid(rows, COLS);

        assert_eq!(
            program.terminal.selection_to_string().as_deref(),
            Some("row 58\nrow 59"),
            "{rows}"
        );
        assert_eq!(row_of_saved(&program.terminal), saved, "{rows}");
        assert_eq!(program.terminal.viewport_text()[0], first, "{rows}");
    }
}

/// The number of characters in all rows. A row that wraps keeps them, and a row that the terminal cuts takes them away.
fn characters(terminal: &Terminal) -> usize {
    let blank = |character: &char| character.is_whitespace();
    all_rows(terminal)
        .iter()
        .flat_map(|row| row.chars())
        .filter(|character| !blank(character))
        .count()
}

proptest! {
    #[test]
    fn no_new_size_cuts_more_than_the_library(
        lines in proptest::collection::vec("[a-z]{0,60}", 1..40),
        cursor in (1..=ROWS, 1..=COLS),
        size in (1..20_u16, 2..80_u16),
    ) {
        let (rows, cols) = size;
        let [keeping, library] = [Resize::Keeping, Resize::Library].map(|how| {
            let mut terminal = plain(ROWS, COLS);
            terminal.feed_static_bytes(format!("{}\x1b[{};{}H#", lines.join("\r\n"), cursor.0, cursor.1).as_bytes());
            let before = characters(&terminal);
            how.apply(&mut terminal, rows, cols);
            (before, characters(&terminal), cursor_row(&terminal))
        });
        // In a narrower terminal the cut can hit a full row where the library cuts a short one.
        let other_row = if cols < COLS { usize::from(cols) } else { 0 };
        prop_assert!(keeping.1 + other_row >= library.1, "{keeping:?} and {library:?}");
        prop_assert!(keeping.2 < usize::from(rows));
    }

    #[test]
    fn a_lower_terminal_cuts_a_row_only_to_keep_the_row_of_the_cursor(
        filled in 1..=usize::from(ROWS),
        cursor in 0..usize::from(ROWS),
        rows in 1..ROWS,
        cols in COLS..80,
    ) {
        let mut terminal = plain(ROWS, COLS);
        let talk = numbered(0..filled);
        terminal.feed_static_bytes(format!("{}\x1b[{};1H", talk.join("\r\n"), cursor + 1).as_bytes());
        terminal.resize_test_grid(rows, cols);
        let kept = all_rows(&terminal);
        let room = cursor + usize::from(rows);
        prop_assert_eq!(&kept, &talk[..filled.min(room)]);
        let (line, column) = terminal.with_term_lock(|term| {
            let point = term.grid().cursor.point;
            (term.grid()[point.line].clone(), point.column)
        });
        prop_assert_eq!(column, Column(0));
        let on_cursor: String = line[..].iter().map(|cell| cell.c).collect();
        prop_assert_eq!(on_cursor.trim_end(), talk.get(cursor).map_or("", String::as_str));
    }
}
