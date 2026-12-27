//! What the screen and the history hold after the rows in view are kept.

use alacritty_terminal::grid::Row;
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use proptest::prelude::*;

use super::{Grid, assert_rows, assert_same_grid, assert_same_screen, is_mark, keep, mark_row, numbered, plain, texts};
use crate::terminal::Terminal;
use crate::{ConversationScrollTracker, extract_grid_snapshot};

const ROWS: u16 = 8;
const COLS: u16 = 24;

/// The text of each line, with the rows of a wrapped line joined.
fn lines(terminal: &Terminal) -> Vec<String> {
    extract_grid_snapshot(terminal, &mut ConversationScrollTracker::default())
        .into_terminal_lines()
        .lines
        .iter()
        .map(|line| line.text.trim_end().to_owned())
        .collect()
}

#[test]
fn the_history_gets_the_filled_rows_and_the_mark_and_the_screen_stays() {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(numbered(0..12).as_bytes());
    terminal
        .feed_static_bytes("\x1b[H\x1b[J\x1b[1;31mone\x1b[0m\r\n\r\n\x1b[44m漢字\x1b[0m two\x1b7\x1b[2;5H".as_bytes());
    let before = Grid::of(&terminal);

    keep(&terminal);

    let after = Grid::of(&terminal);
    assert_same_screen(&after, &before, "the screen of the program");
    assert_rows(&after.history, &before.history_after_clear(), "the history");
    let added = &texts(&after.history)[before.history.len()..];
    assert_eq!(added.len(), 4, "the blank rows below the text are left out: {added:?}");
    assert_eq!(
        (added[0].as_str(), added[1].as_str(), added[3].as_str()),
        ("one", "", "Conversation cleared")
    );
}

#[test]
fn an_empty_screen_gives_only_a_mark() {
    for cols in [COLS, 5] {
        let terminal = plain(ROWS, cols);
        let before = Grid::of(&terminal);

        keep(&terminal);

        let after = Grid::of(&terminal);
        assert_same_screen(&after, &before, "an empty screen");
        assert_rows(&after.history, &[mark_row(cols.into())], &format!("{cols} cells"));
    }
}

#[test]
fn a_clear_on_the_alternate_screen_keeps_nothing() {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(numbered(0..12).as_bytes());
    terminal.feed_static_bytes(b"\x1b[?1049h\x1b[Hmenu");
    let before = Grid::of(&terminal);
    select(&terminal, SelectionType::Simple, (0, 0), (0, 3));

    keep(&terminal);

    assert_same_grid(&Grid::of(&terminal), &before, "the alternate screen");
    let selected = terminal.term.lock().selection_to_string();
    assert_eq!(selected.as_deref(), Some("menu"));
    terminal.feed_static_bytes(b"\x1b[?1049l");
    assert_eq!(Grid::of(&terminal).marks(), 0);
}

#[test]
fn a_history_with_less_room_drops_its_oldest_rows() {
    for limit in [1, 3, 8, 9, 12, 20] {
        let terminal = Terminal::new_static(ROWS, COLS, limit, true, b"", false);
        terminal.feed_static_bytes(numbered(0..40).as_bytes());
        let before = Grid::of(&terminal);
        assert_eq!(before.history.len(), limit);

        keep(&terminal);

        let after = Grid::of(&terminal);
        let all = before.history_after_clear();
        assert_same_screen(&after, &before, &format!("a history of {limit} rows"));
        assert_rows(
            &after.history,
            &all[all.len() - limit..],
            &format!("a history of {limit} rows"),
        );
    }
}

#[test]
fn a_line_that_began_in_the_history_stays_one_line() {
    let terminal = plain(4, 20);
    let long = "a line that needs more than two rows of this narrow terminal";
    terminal.feed_static_bytes(format!("{long}\r\nshort\r\n").as_bytes());
    assert!(
        Grid::of(&terminal)
            .history
            .last()
            .is_some_and(|row| row[Column(19)].flags.contains(Flags::WRAPLINE)),
        "the line crosses the edge of the history"
    );

    keep(&terminal);

    assert_eq!(lines(&terminal)[..3], [long, "short", "Conversation cleared"]);
}

#[test]
fn the_mark_is_a_line_of_its_own_below_a_row_that_wrapped() {
    let terminal = plain(4, 20);
    terminal.feed_static_bytes(b"a line of more than twenty cells\x1b[1K\x1b[J\x1b[2;1H\x1b[J");
    assert!(
        Grid::of(&terminal).screen[0][Column(19)]
            .flags
            .contains(Flags::WRAPLINE)
    );

    keep(&terminal);

    let after = Grid::of(&terminal);
    assert!(is_mark(&after.history[1]));
    assert!(!after.history[0][Column(19)].flags.contains(Flags::WRAPLINE));
    assert!(
        after.screen[0][Column(19)].flags.contains(Flags::WRAPLINE),
        "the row of the program keeps its own end"
    );
    assert_eq!(lines(&terminal)[..2], ["a line of more than", "Conversation cleared"]);
}

#[test]
fn a_person_who_scrolled_up_keeps_the_same_rows() {
    for offset in [1, 5, 8, 20] {
        let mut terminal = plain(ROWS, COLS);
        terminal.feed_static_bytes(numbered(0..40).as_bytes());
        terminal.feed_static_bytes(b"last row");
        terminal.set_scrollback(offset);
        let before = terminal.viewport_text();

        keep(&terminal);

        assert_eq!(terminal.viewport_text(), before, "scrolled up by {offset} rows");
        assert_eq!(terminal.scrollback(), offset + usize::from(ROWS) + 1);
    }
}

#[test]
fn a_person_at_the_end_stays_at_the_end() {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(numbered(0..40).as_bytes());

    keep(&terminal);

    assert_eq!(terminal.scrollback(), 0);
}

fn select(terminal: &Terminal, kind: SelectionType, from: (i32, usize), to: (i32, usize)) -> Option<String> {
    let mut term = terminal.term.lock();
    let point = |(line, column)| Point::new(alacritty_terminal::index::Line(line), Column(column));
    let mut selection = Selection::new(kind, point(from), Side::Left);
    selection.update(point(to), Side::Right);
    term.selection = Some(selection);
    term.selection_to_string()
}

#[test]
fn a_selection_keeps_its_text() {
    let kinds = [
        SelectionType::Simple,
        SelectionType::Block,
        SelectionType::Semantic,
        SelectionType::Lines,
    ];
    let places = [
        ((-9, 1), (-7, 3)),
        ((-2, 1), (3, 4)),
        ((1, 0), (2, 5)),
        ((7, 0), (7, 4)),
    ];
    for kind in kinds {
        for (from, to) in places {
            let terminal = plain(ROWS, COLS);
            terminal.feed_static_bytes(numbered(0..40).as_bytes());
            terminal.feed_static_bytes(b"last row");
            let selected = select(&terminal, kind, from, to);
            assert!(selected.as_ref().is_some_and(|text| !text.is_empty()));

            keep(&terminal);

            let kept = terminal.term.lock().selection_to_string();
            assert_eq!(kept, selected, "{kind:?} from {from:?} to {to:?}");
        }
    }
}

#[test]
fn a_selection_that_ends_below_the_text_goes_away() {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(b"one\r\ntwo");
    select(&terminal, SelectionType::Simple, (0, 0), (5, 3));

    keep(&terminal);

    assert!(terminal.term.lock().selection.is_none());
}

#[test]
fn the_cursor_of_the_vi_mode_stays_on_its_row() {
    for offset in [0, 1, 20] {
        let mut terminal = plain(ROWS, COLS);
        terminal.feed_static_bytes(numbered(0..40).as_bytes());
        terminal.feed_static_bytes(b"last row");
        terminal.set_scrollback(offset);
        terminal.term.lock().toggle_vi_mode();
        terminal.term.lock().vi_mode_cursor.point.line -= 2;
        let row_of_cursor = |terminal: &Terminal| {
            let term = terminal.term.lock();
            super::text(&term.grid()[term.vi_mode_cursor.point.line])
        };
        let before = row_of_cursor(&terminal);

        keep(&terminal);

        assert_eq!(row_of_cursor(&terminal), before, "scrolled up by {offset} rows");
    }
}

#[test]
fn the_mark_stays_one_row_through_each_width_and_height() {
    let paragraph = "a paragraph that wraps in each of these widths, because it is longer than all of them are";
    for (rows, cols) in [(8, 21), (8, 90), (3, 24), (20, 24), (5, 40), (30, 30)] {
        let kept = plain(ROWS, COLS);
        kept.feed_static_bytes(format!("{paragraph}\r\n{}", numbered(0..12)).as_bytes());
        let before = lines(&kept);
        keep(&kept);
        let after = lines(&kept);

        kept.resize_grid_locked(COLS, rows, cols);
        kept.resize_grid_locked(cols, ROWS, COLS);

        assert_eq!(Grid::of(&kept).marks(), 1, "{rows} rows of {cols} cells");
        assert_eq!(lines(&kept), after, "{rows} rows of {cols} cells");
        assert_eq!(after[..before.len()], before);
    }
}

/// A terminal with `rows` more rows than at its clear, so that the last of them has the mark in view again.
fn grown_after_a_clear(rows: u16) -> Terminal {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(numbered(0..12).as_bytes());
    keep(&terminal);
    terminal.feed_static_bytes(b"\x1b[H\x1b[Jnew talk\r\nnew prompt");
    terminal.resize_grid_locked(COLS, ROWS + rows, COLS);
    let grid = Grid::of(&terminal);
    assert_eq!(grid.marks(), 1);
    assert!(
        is_mark(&grid.screen[usize::from(rows) - 1]),
        "{:?}",
        texts(&grid.screen)
    );
    terminal
}

#[test]
fn each_clear_has_one_mark_when_the_terminal_grew_between_them() {
    for rows in [1, 3] {
        let terminal = grown_after_a_clear(rows);
        let mut wanted = Grid::of(&terminal);
        wanted.history = wanted.history_after_clear();
        wanted.screen[usize::from(rows) - 1] = Row::new(COLS.into());

        keep(&terminal);

        let grid = Grid::of(&terminal);
        assert_same_grid(&grid, &wanted, &format!("{rows} more rows"));
        assert_eq!(grid.marks(), 2, "{rows} more rows");
    }
}

#[test]
fn a_mark_that_came_into_view_goes_back_to_the_history_once() {
    for rows in [1, 3, 6] {
        let terminal = grown_after_a_clear(rows);
        let grown = lines(&terminal);
        assert_eq!(grown.iter().filter(|line| line.starts_with("row ")).count(), 12);

        // The program draws its own rows again. They start below the mark.
        let top = rows + 1;
        terminal.feed_static_bytes(format!("\x1b[{top};1H\x1b[Jnew talk\r\nnew prompt").as_bytes());
        assert_eq!(lines(&terminal), grown, "{rows} more rows");
        terminal.resize_grid_locked(COLS, ROWS, COLS);

        let grid = Grid::of(&terminal);
        assert_eq!(grid.marks(), 1, "{rows} more rows");
        assert_eq!(lines(&terminal), grown, "{rows} more rows");
        assert!(!grid.history.is_empty(), "{rows} more rows");
    }
}

#[test]
fn a_row_that_the_program_wrote_over_a_mark_stays_in_view() {
    let terminal = grown_after_a_clear(1);
    terminal.feed_static_bytes(b"\x1b[1;14Htext\x1b[3;5H");
    let before = Grid::of(&terminal);
    assert_eq!(texts(&before.screen)[0], "Conversation textred");

    keep(&terminal);

    assert_same_screen(&Grid::of(&terminal), &before, "the text of the program");
}

#[test]
fn a_program_that_draws_again_after_a_new_width_gets_the_same_screen() {
    for cols in [22, 60] {
        let (with, without) = (plain(ROWS, COLS), plain(ROWS, COLS));
        for terminal in [&with, &without] {
            terminal.feed_static_bytes(format!("{}a short prompt", numbered(0..12)).as_bytes());
        }
        keep(&with);
        for terminal in [&with, &without] {
            terminal.resize_grid_locked(COLS, ROWS, cols);
            terminal.feed_static_bytes(b"\x1b[H\x1b[Jnew prompt");
        }

        assert_same_screen(&Grid::of(&with), &Grid::of(&without), &format!("{cols} cells"));
        assert_eq!(Grid::of(&with).marks(), 1, "{cols} cells");
    }
}

/// A piece of output that a program can print, in no special order.
fn piece() -> impl Strategy<Value = Vec<u8>> {
    const CONTROLS: &str = "\x1b[J \x1b[1J \x1b[2J \x1b[3J \x1b[K \x1b[1K \x1b7 \x1b8 \x1b[L \x1b[2M \x1bM \x1b[S \x1b[2T \
        \x1b[?6h \x1b[?6l \x1b[4h \x1b[4l \x1b[?7l \x1b[?7h \x1b[31;1m \x1b[44m \x1b[0m \x1bH \t \x1b[3g \x1b(0 \x1b(B \
        \x1b[?25l \x1b[?25h \x1b[?1049h \x1b[?1049l \x1b]8;;https://example.com/\x1b\\ \x1b]8;;\x1b\\ \x1b[3P \x1b[2@ \
        \x1b[4X";
    prop_oneof![
        5 => "[a-z ]{1,40}".prop_map(String::into_bytes),
        1 => "[漢字é]{1,14}".prop_map(String::into_bytes),
        4 => Just(b"\r\n".to_vec()),
        2 => (1..=ROWS + 1, 1..=COLS).prop_map(|(row, column)| format!("\x1b[{row};{column}H").into_bytes()),
        1 => (1..=ROWS, 1..=ROWS).prop_map(|(top, bottom)| format!("\x1b[{top};{bottom}r").into_bytes()),
        4 => proptest::sample::select(CONTROLS.split(' ').collect::<Vec<_>>()).prop_map(|control| control.as_bytes().to_vec()),
    ]
}

fn output() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(piece(), 0..40).prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn a_program_sees_no_difference(before in output(), after in output()) {
        let (with, without) = (plain(ROWS, COLS), plain(ROWS, COLS));
        with.feed_static_bytes(&before);
        without.feed_static_bytes(&before);

        keep(&with);

        let (kept, untouched) = (Grid::of(&with), Grid::of(&without));
        assert_same_screen(&kept, &untouched, "at the marker");
        if untouched.mode.contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
            assert_rows(&kept.history, &untouched.history, "the history of the alternate screen");
        } else {
            assert_rows(&kept.history, &untouched.history_after_clear(), "the history at the marker");
        }

        with.feed_static_bytes(&after);
        without.feed_static_bytes(&after);
        assert_same_screen(&Grid::of(&with), &Grid::of(&without), "after more output");
    }
}
