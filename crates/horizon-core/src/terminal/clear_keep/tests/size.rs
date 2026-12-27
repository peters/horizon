//! A new size of a terminal after a clear.

use alacritty_terminal::grid::Row;
use alacritty_terminal::selection::SelectionType;
use proptest::prelude::*;

use super::keep::select;
use super::readers::{Away, marked, read};
use super::{
    ClearMark, Grid, HISTORY, OWNER, Program, assert_same_grid, assert_same_screen, is_mark, launch_of, lines, marker,
    numbered, options, plain, texts, wait_until,
};
use crate::terminal::clear_keep::keep::line;
use crate::terminal::{Terminal, TerminalDimensions};
use crate::{ConversationScrollTracker, TrackerTransition};

const ROWS: u16 = 8;
const COLS: u16 = 24;

/// The bytes that erase each row of a screen of `rows` rows and put the cursor at its top, as Claude Code does it.
pub(super) fn erase(rows: u16) -> String {
    format!("\x1b[H{}\x1b[H", "\x1b[2K\x1b[1B".repeat(rows.into()))
}

/// A program that draws as Claude Code does: after a new size it erases the screen and draws its own rows from the top.
struct Model {
    terminal: Terminal,
    size: (u16, u16),
    /// The lines before the newest clear, with the mark of each clear.
    cleared: Vec<String>,
    /// The lines since the newest clear.
    talk: Vec<String>,
    said: usize,
}

impl Model {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            terminal: plain(rows, cols),
            size: (rows, cols),
            cleared: Vec::new(),
            talk: Vec::new(),
            said: 0,
        }
    }

    fn say(&mut self, count: usize) {
        for _ in 0..count {
            let line = format!("line {}", self.said);
            let start = if self.talk.is_empty() { "" } else { "\r\n" };
            self.terminal.feed_static_bytes(format!("{start}{line}").as_bytes());
            self.talk.push(line);
            self.said += 1;
        }
    }

    fn clear(&mut self) {
        self.terminal.clear_for_test();
        self.terminal.feed_static_bytes(erase(self.size.0).as_bytes());
        self.cleared.append(&mut self.talk);
        self.cleared.push(ClearMark::TEXT.to_owned());
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.terminal.resize_grid_locked(self.size.1, rows, cols);
        self.size = (rows, cols);
    }

    fn draw_again(&self) {
        let shown = self.talk.len().saturating_sub(self.size.0.into());
        let rows = self.talk[shown..].join("\r\n");
        self.terminal
            .feed_static_bytes(format!("{}{rows}", erase(self.size.0)).as_bytes());
    }

    /// Show a menu on the alternate screen, give the terminal each of `sizes`, and go back to the talk.
    fn show_menu(&mut self, sizes: &[(u16, u16)]) {
        self.terminal.feed_static_bytes(b"\x1b[?1049h\x1b[Hmenu");
        for (rows, cols) in sizes {
            self.resize(*rows, *cols);
            self.terminal
                .feed_static_bytes(format!("{}menu of {rows} rows", erase(*rows)).as_bytes());
        }
        self.terminal.feed_static_bytes(b"\x1b[?1049l");
    }

    #[track_caller]
    fn assert_whole(&self, what: &str) {
        let mut got = lines(&self.terminal);
        while got.last().is_some_and(String::is_empty) {
            got.pop();
        }
        assert_eq!(got, [self.cleared.as_slice(), &self.talk].concat(), "{what}");
        assert!(!Grid::of(&self.terminal).has_mark_in_view(), "{what}");
    }
}

/// A terminal with 40 rows before its clear and `talk` rows after it.
fn cleared(talk: usize) -> Model {
    let mut model = Model::new(ROWS, COLS);
    model.say(40);
    model.clear();
    model.say(talk);
    model
}

#[derive(Clone, Debug)]
enum Step {
    Say(usize),
    Clear,
    Size(u16, u16),
    Menu(Vec<(u16, u16)>),
}

fn step() -> impl Strategy<Value = Step> {
    // The lines of the program have one row in each of these widths, and a mark can have more.
    let size = || (1..40_u16, prop_oneof![9..20_u16, 20..60_u16]);
    prop_oneof![
        3 => (1..12_usize).prop_map(Step::Say),
        1 => Just(Step::Clear),
        3 => size().prop_map(|(rows, cols)| Step::Size(rows, cols)),
        1 => proptest::collection::vec(size(), 0..3).prop_map(Step::Menu),
    ]
}

proptest! {
    #[test]
    fn no_size_takes_a_row_or_a_mark_from_the_history(steps in proptest::collection::vec(step(), 1..24)) {
        let mut model = Model::new(ROWS, COLS);
        for step in steps {
            match step {
                Step::Say(count) => model.say(count),
                Step::Clear => model.clear(),
                Step::Size(rows, cols) => {
                    model.resize(rows, cols);
                    model.assert_whole("at the new size");
                    model.draw_again();
                }
                Step::Menu(sizes) => {
                    model.show_menu(&sizes);
                    model.assert_whole("after the menu");
                    model.draw_again();
                }
            }
            model.assert_whole("after the program drew its rows");
        }
    }
}

#[test]
fn the_rows_since_the_clear_go_to_the_top_of_a_higher_terminal() {
    for (talk, rows, cols) in [
        (3, 9, COLS),
        (3, 14, COLS),
        (3, 60, COLS),
        (3, 14, 60),
        (8, 10, COLS),
        (20, 30, 30),
    ] {
        let mut model = cleared(talk);
        model.terminal.feed_static_bytes(b"\x1b[44m\x1b[1;3H\x1b7\x1b[2;5H");
        let before = Grid::of(&model.terminal);
        let hidden = talk.saturating_sub(ROWS.into());

        model.resize(rows, cols);

        let what = format!("{talk} rows in a terminal of {rows} rows and {cols} cells");
        model.assert_whole(&what);
        let grid = Grid::of(&model.terminal);
        assert!(grid.history.last().is_some_and(is_mark), "{what}");
        assert_eq!(texts(&grid.screen)[..talk], model.talk, "{what}");
        assert!(grid.screen[talk..].iter().all(Row::is_clear), "{what}");
        let place = |grid: &Grid| (grid.cursor.point, grid.saved_cursor.point);
        let (mut cursor, mut saved) = place(&before);
        cursor.line += hidden;
        saved.line += hidden;
        assert_eq!(place(&grid), (cursor, saved), "{what}");
    }
}

/// Rows that join in a wider terminal bring the mark into view without a new row. The engine does not move the saved
/// cursor and the cursor of the vi mode with them.
#[test]
fn a_wider_terminal_that_joins_rows_has_each_cursor_on_its_screen() {
    for rows in [ROWS, ROWS + 3, ROWS - 2] {
        let terminal = plain(ROWS, 12);
        terminal.feed_static_bytes(numbered(0..20).as_bytes());
        terminal.clear_for_test();
        let talk = format!("{}a line that wraps two times\r\nprompt", erase(ROWS));
        terminal.feed_static_bytes(format!("{talk}\x1b[H\x1b7\x1b[4;7H").as_bytes());
        {
            let mut term = terminal.term.lock();
            term.toggle_vi_mode();
            term.vi_mode_cursor.point.line = line(0);
        }

        terminal.resize_grid_locked(12, rows, 60);

        let grid = Grid::of(&terminal);
        let what = format!("{rows} rows");
        assert!(grid.history.last().is_some_and(is_mark), "{what}");
        assert_eq!(
            texts(&grid.screen)[..2],
            ["a line that wraps two times", "prompt"],
            "{what}"
        );
        assert_eq!((grid.cursor.point.line.0, grid.cursor.point.column.0), (1, 6), "{what}");
        assert_eq!(grid.saved_cursor.point.line.0, 0, "{what}");
        assert_eq!(terminal.term.lock().vi_mode_cursor.point.line.0, 0, "{what}");
        assert_eq!(terminal.scrollback(), 0, "{what}");
    }
}

#[test]
fn a_paragraph_above_the_mark_stays_whole() {
    let paragraph = "a paragraph that wraps in each of these widths, because it is longer than all of them are";
    for (rows, cols) in [(10, 24), (12, 21), (30, 60), (4, 40)] {
        let terminal = plain(ROWS, COLS);
        terminal.feed_static_bytes(format!("{}{paragraph}", numbered(0..12)).as_bytes());
        terminal.clear_for_test();
        terminal.feed_static_bytes(format!("{}new talk", erase(ROWS)).as_bytes());
        let before = lines(&terminal);
        assert_eq!(before[12..], [paragraph, ClearMark::TEXT, "new talk"]);

        terminal.resize_grid_locked(COLS, rows, cols);
        terminal.feed_static_bytes(format!("{}new talk", erase(rows)).as_bytes());

        assert_eq!(lines(&terminal), before, "{rows} rows of {cols} cells");
    }
}

#[test]
fn a_person_who_scrolled_up_keeps_the_first_row_at_a_new_height() {
    for talk in [2, 6, 12] {
        for offset in [0, 1, 2, 5, 12, 30] {
            for rows in [ROWS + 1, ROWS + 3, ROWS + 6, ROWS + 30, ROWS + 80] {
                let mut model = cleared(talk);
                model.terminal.set_scrollback(offset);
                let first = |terminal: &Terminal| terminal.viewport_text().first().cloned();
                let before = first(&model.terminal);
                let history = Grid::of(&model.terminal).history.len();

                model.resize(rows, COLS);

                let what = format!("{talk} rows, scrolled up by {offset} rows, then {rows} rows");
                if offset == 0 {
                    assert_eq!(model.terminal.scrollback(), 0, "{what}");
                } else if history - offset <= Grid::of(&model.terminal).history.len() {
                    assert_eq!(first(&model.terminal), before, "{what}");
                } else {
                    // The person was at the talk of now, which is on the screen as a whole.
                    assert_eq!(model.terminal.scrollback(), 0, "{what}");
                }
            }
        }
    }
}

#[test]
fn a_selection_keeps_its_text_at_a_new_height() {
    for kind in [SelectionType::Simple, SelectionType::Block, SelectionType::Lines] {
        for (from, to) in [
            ((-6, 1), (-3, 4)),
            ((-1, 0), (-1, 11)),
            ((-2, 2), (1, 4)),
            ((0, 0), (2, 5)),
        ] {
            for rows in [ROWS + 1, ROWS + 5, ROWS + 60] {
                let mut model = cleared(3);
                let selected = select(&model.terminal, kind, from, to);
                assert!(selected.as_ref().is_some_and(|text| !text.is_empty()));

                model.resize(rows, COLS);

                let kept = model.terminal.term.lock().selection_to_string();
                assert_eq!(kept, selected, "{kind:?} from {from:?} to {to:?}, then {rows} rows");
            }
        }
    }
}

#[test]
fn each_line_keeps_its_id_at_a_new_height() {
    let mut model = cleared(3);
    let mut tracker = ConversationScrollTracker::default();
    let (mut before, _) = read(&model.terminal, &mut tracker);
    before.retain(|_, text| !text.is_empty());
    for rows in [ROWS + 2, ROWS + 20, 4, ROWS] {
        model.resize(rows, COLS);
        let (at_size, transition) = read(&model.terminal, &mut tracker);
        assert_eq!(transition, TrackerTransition::Continuous, "{rows} rows");
        model.draw_again();
        let (after, transition) = read(&model.terminal, &mut tracker);
        assert_eq!(transition, TrackerTransition::Continuous, "{rows} rows");
        for (id, text) in &before {
            assert_eq!(at_size.get(id), Some(text), "{rows} rows at the new size");
            assert_eq!(after.get(id), Some(text), "{rows} rows after the program drew its rows");
        }
    }
}

#[test]
fn a_mark_of_the_person_stays_on_its_line_at_a_new_height() {
    let terminal = plain(ROWS, COLS);
    let mut commands = Vec::new();
    for command in 0..6 {
        let line = format!("$ command {command}");
        terminal.feed_static_bytes(line.as_bytes());
        terminal.note_test_line_mark_input(format!("command {command}\r").as_bytes());
        terminal.feed_static_bytes(b"\r\nits output\r\n");
        commands.push(line);
        if command == 4 {
            terminal.clear_for_test();
            terminal.feed_static_bytes(erase(ROWS).as_bytes());
        }
    }
    assert_eq!(marked(&terminal), commands);

    for (before, rows) in [(ROWS, ROWS + 2), (ROWS + 2, ROWS + 20), (ROWS + 20, 4), (4, ROWS)] {
        terminal.resize_grid_locked(COLS, rows, COLS);
        assert_eq!(marked(&terminal), commands, "from {before} to {rows} rows");
    }
}

#[test]
fn sync_an_away_device_has_the_same_rows_at_a_new_height() {
    let mut model = cleared(3);
    let mut away = Away::new();
    away.follow(&model.terminal);
    for (rows, cols) in [(ROWS + 2, COLS), (ROWS + 20, 60), (4, COLS)] {
        model.resize(rows, cols);
        for step in ["at the new size", "after the next line"] {
            away.follow(&model.terminal);

            let (wanted, got) = (Grid::of(&model.terminal), Grid::of(&away.terminal));
            assert_eq!(texts(&got.history), texts(&wanted.history), "{rows} rows, {step}");
            assert_eq!(texts(&got.screen), texts(&wanted.screen), "{rows} rows, {step}");
            model.draw_again();
            model.say(1);
        }
        away.follow(&model.terminal);
    }
}

#[test]
fn a_full_history_keeps_the_mark_at_a_new_height() {
    for limit in [1, 2, 5, 12] {
        let terminal = Terminal::new_static(ROWS, COLS, limit, true, b"", false);
        terminal.feed_static_bytes(numbered(0..40).as_bytes());
        terminal.clear_for_test();
        terminal.feed_static_bytes(format!("{}new talk", erase(ROWS)).as_bytes());
        let before = Grid::of(&terminal);
        assert_eq!(before.history.len(), limit);

        terminal.resize_grid_locked(COLS, ROWS + 6, COLS);
        terminal.resize_grid_locked(COLS, ROWS, COLS);

        assert_same_grid(&Grid::of(&terminal), &before, &format!("a history of {limit} rows"));
    }
}

#[test]
fn the_cursor_of_the_vi_mode_stays_on_its_row_at_a_new_height() {
    let row_of_cursor = |terminal: &Terminal| {
        let term = terminal.term.lock();
        super::text(&term.grid()[term.vi_mode_cursor.point.line])
    };
    for offset in [0, 1, 2, 5, 12, 30] {
        for row in 0..usize::from(ROWS) {
            for rows in [ROWS + 1, ROWS + 3, ROWS + 30] {
                let mut model = cleared(5);
                model.terminal.set_scrollback(offset);
                {
                    let mut term = model.terminal.term.lock();
                    term.toggle_vi_mode();
                    term.vi_mode_cursor.point.line = line(row) - offset;
                }
                let before = row_of_cursor(&model.terminal);

                model.resize(rows, COLS);

                let what = format!("row {row}, scrolled up by {offset} rows, then {rows} rows");
                assert_eq!(row_of_cursor(&model.terminal), before, "{what}");
            }
        }
    }
}

#[test]
fn a_new_size_during_a_menu_leaves_the_clear_in_the_history() {
    for sizes in [
        vec![(ROWS + 1, COLS)],
        vec![(ROWS + 6, COLS)],
        vec![(ROWS + 60, 60)],
        vec![(ROWS + 6, COLS), (3, 11), (ROWS + 2, COLS)],
    ] {
        let mut model = cleared(3);

        model.show_menu(&sizes);

        let what = format!("{sizes:?}");
        model.assert_whole(&what);
        let grid = Grid::of(&model.terminal);
        assert!(grid.history.last().is_some_and(is_mark), "{what}");
        assert_eq!(texts(&grid.screen)[..3], model.talk, "{what}");
        assert_eq!(
            (grid.cursor.point.line.0, grid.cursor.point.column.0),
            (2, model.talk[2].len()),
            "{what}"
        );
        model.draw_again();
        model.assert_whole(&what);
    }
}

/// The modes, the cursors and the cells of the alternate screen are the same as in a terminal without a clear.
#[test]
fn a_menu_sees_no_difference_at_a_new_size() {
    let menu =
        "\x1b[>5u\x1b[?1049h\x1b[>1u\x1b[=9u\x1b[H\x1b[44mmenu\x1b[0m\r\n  first\r\n\x1b[31m  \x1b7second\x1b[1;3H";
    let after = ["\x1b8", "\x1b[<u", "text", "\x1b[?1049l", "\x1b[<u", "\r\nmore"];
    for (rows, cols) in [
        (ROWS + 1, COLS),
        (ROWS + 20, COLS),
        (3, COLS),
        (ROWS + 5, 50),
        (ROWS, 11),
    ] {
        let (with, without) = (plain(ROWS, COLS), plain(ROWS, COLS));
        with.feed_static_bytes(numbered(0..12).as_bytes());
        with.clear_for_test();
        with.feed_static_bytes(erase(ROWS).as_bytes());
        let mut selected = Vec::new();
        for terminal in [&with, &without] {
            terminal.feed_static_bytes(format!("talk{menu}").as_bytes());
            select(terminal, SelectionType::Simple, (1, 2), (1, 6));

            terminal.resize_grid_locked(COLS, rows, cols);

            selected.push(terminal.term.lock().selection_to_string());
        }

        let what = format!("{rows} rows of {cols} cells");
        assert_same_grid(&Grid::of(&with), &Grid::of(&without), &what);
        assert_eq!(selected[0], selected[1], "{what}");
        for output in after {
            with.feed_static_bytes(output.as_bytes());
            without.feed_static_bytes(output.as_bytes());
            assert_same_screen(
                &Grid::of(&with),
                &Grid::of(&without),
                &format!("{what}, after {output:?}"),
            );
        }
        assert_eq!(Grid::of(&with).marks(), 1, "{what}");
    }
}

#[test]
fn each_line_keeps_its_id_when_a_menu_gets_a_new_size() {
    let mut model = cleared(3);
    let mut tracker = ConversationScrollTracker::default();
    let (mut before, _) = read(&model.terminal, &mut tracker);
    before.retain(|_, text| !text.is_empty());
    for rows in [ROWS + 2, ROWS + 20, 4] {
        model.terminal.feed_static_bytes(b"\x1b[?1049h\x1b[Hmenu");
        read(&model.terminal, &mut tracker);
        model.resize(rows, COLS);
        read(&model.terminal, &mut tracker);
        model.terminal.feed_static_bytes(b"\x1b[?1049l");
        let (after, _) = read(&model.terminal, &mut tracker);
        for (id, text) in &before {
            assert_eq!(after.get(id), Some(text), "{rows} rows");
        }
    }
}

#[test]
fn sync_an_away_device_has_the_same_rows_when_a_menu_gets_a_new_size() {
    let mut model = cleared(3);
    let mut away = Away::new();
    away.follow(&model.terminal);
    for (rows, cols) in [(ROWS + 2, COLS), (ROWS + 20, 60), (4, COLS)] {
        for output in [
            Some("\x1b[?1049h\x1b[Hmenu"),
            None,
            Some("\x1b[2Jnew menu"),
            Some("\x1b[?1049l"),
        ] {
            match output {
                Some(output) => model.terminal.feed_static_bytes(output.as_bytes()),
                None => model.resize(rows, cols),
            }
            away.follow(&model.terminal);

            let (wanted, got) = (Grid::of(&model.terminal), Grid::of(&away.terminal));
            let what = format!("{rows} rows, {output:?}");
            assert_eq!(texts(&got.screen), texts(&wanted.screen), "{what}");
        }
        let (wanted, got) = (Grid::of(&model.terminal), Grid::of(&away.terminal));
        assert_eq!(texts(&got.history), texts(&wanted.history), "{rows} rows");
        model.draw_again();
        model.say(1);
        away.follow(&model.terminal);
    }
}

/// A terminal without a clear has the sizes of the engine, also when its program shows the alternate screen.
#[test]
fn a_terminal_without_a_clear_has_no_other_rows_at_a_new_size() {
    let long = "a long line that wraps in a narrow terminal";
    let row_of_other = plain(ROWS, COLS).clear_row_for_test();
    for menu in ["", "\x1b[?1049h\x1b[Hmenu"] {
        let terminals = [plain(ROWS, COLS), plain(ROWS, COLS)];
        for terminal in &terminals {
            terminal.feed_static_bytes(format!("{}{row_of_other}\r\n{long}", numbered(0..12)).as_bytes());
            terminal.feed_static_bytes(menu.as_bytes());
        }
        let [with, engine] = terminals;
        let mut before = COLS;
        for (rows, cols) in [(ROWS + 4, COLS), (ROWS + 4, 11), (ROWS, 40), (30, 40)] {
            with.resize_grid_locked(before, rows, cols);
            engine.term.lock().resize(TerminalDimensions::new(rows, cols));
            before = cols;
            let what = format!("{rows} rows of {cols} cells after {menu:?}");
            assert_same_grid(&Grid::of(&with), &Grid::of(&engine), &what);
        }
        for terminal in [&with, &engine] {
            terminal.feed_static_bytes(b"\x1b[?1049l");
        }
        assert_same_grid(&Grid::of(&with), &Grid::of(&engine), "after the menu");
    }
}

#[test]
fn a_new_size_of_a_live_panel_leaves_the_clear_in_the_history() {
    let (mut program, mut terminal) = Program::attach(options(ROWS, COLS, launch_of(OWNER)), b"");
    program.print(format!("{}{}{}new talk", numbered(0..12), marker(), erase(ROWS)));
    wait_until(&terminal, "the clear", |grid| {
        grid.marks() == 1 && texts(&grid.screen)[0] == "new talk"
    });
    let before = lines(&terminal);

    terminal.resize(ROWS + 2, COLS, 8, 16);
    program.print(format!("{}new talk\r\nthe end", erase(ROWS + 2)));
    super::wait_for_text(&terminal, "the end");

    let after = lines(&terminal);
    assert_eq!(after[..before.len()], before);
    assert_eq!(after[before.len()], "the end");
    assert_eq!(Grid::of(&terminal).history.len() + 1, before.len());
    assert!(before.len() < HISTORY);
}
