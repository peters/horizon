//! The parts that the tests of a lower terminal share.

mod clear;
mod drag;
mod readers;
mod recordings;
mod rule;
mod wait;

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::Line;

use crate::terminal::{Terminal, TerminalDimensions};

const ROWS: u16 = 12;
const COLS: u16 = 40;
const HISTORY: usize = 2_000;
/// The rows from the prompt of a [`Program`] to its last row with text.
const BELOW_PROMPT: usize = 2;

fn plain(rows: u16, cols: u16) -> Terminal {
    Terminal::new_static(rows, cols, HISTORY, true, b"", false)
}

fn numbered(rows: std::ops::Range<usize>) -> Vec<String> {
    rows.map(|row| format!("row {row}")).collect()
}

/// The text of each row of the history and of the screen.
fn rows_of(terminal: &Terminal) -> (Vec<String>, Vec<String>) {
    terminal.with_term_lock(|term| {
        let text = |line: i32| {
            let cells = &term.grid()[Line(line)][..];
            let text: String = cells.iter().map(|cell| cell.c).collect();
            text.trim_end().to_owned()
        };
        let count = |rows: usize| i32::try_from(rows).expect("a small terminal");
        let history = (-count(term.grid().history_size())..0).map(text).collect();
        (history, (0..count(term.screen_lines())).map(text).collect())
    })
}

/// The text of all rows down to the last one with text.
fn all_rows(terminal: &Terminal) -> Vec<String> {
    let (mut rows, screen) = rows_of(terminal);
    rows.extend(screen);
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows
}

/// The number of rows in `wanted` that `got` does not have, and the number of rows that `got` has more than one time.
fn lost_and_doubled(got: &[String], wanted: &[String]) -> (usize, usize) {
    let times = |row: &String| got.iter().filter(|other| *other == row).count();
    let lost = wanted.iter().filter(|row| times(row) == 0).count();
    let doubled = wanted.iter().map(|row| times(row).saturating_sub(1)).sum();
    (lost, doubled)
}

/// How a terminal gets a new size.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Resize {
    /// As a panel does it.
    Keeping,
    /// As the terminal library alone does it.
    Library,
}

impl Resize {
    fn apply(self, terminal: &mut Terminal, rows: u16, cols: u16) {
        match self {
            Self::Keeping => terminal.resize_test_grid(rows, cols),
            Self::Library => {
                terminal.term.lock().resize(TerminalDimensions::new(rows, cols));
                (terminal.rows, terminal.cols) = (rows, cols);
            }
        }
    }
}

/// A program that draws as Claude Code does. Its field is at the end, with the cursor in the prompt and one blank row
/// below. After a new size it erases the screen and draws the last rows that fit, and counts the other rows as history.
struct Program {
    terminal: Terminal,
    talk: Vec<String>,
    menu: Vec<String>,
}

impl Program {
    fn new(rows: u16, cols: u16, talk: Vec<String>) -> Self {
        let program = Self {
            terminal: plain(rows, cols),
            talk,
            menu: Vec::new(),
        };
        let all = program.frame().join("\r\n");
        program.terminal.feed_static_bytes(all.as_bytes());
        program.go_to_prompt();
        program
    }

    fn frame(&self) -> Vec<String> {
        let rule = "-".repeat(self.terminal.cols.into());
        let field = [rule.clone(), "> ".to_owned(), rule, "  status".to_owned()];
        let mut rows = [self.talk.as_slice(), &field, &self.menu].concat();
        rows.push(String::new());
        rows
    }

    /// Show a menu of `rows` rows below the field, at the end of the output.
    fn open_menu(&mut self, rows: usize) {
        let down = BELOW_PROMPT + 1;
        self.menu = (0..rows).map(|row| format!("  /command {row}")).collect();
        let menu = self.menu.join("\r\n");
        self.terminal
            .feed_static_bytes(format!("\r\x1b[{down}B{menu}\r\n").as_bytes());
        self.go_to_prompt();
    }

    fn go_to_prompt(&self) {
        let up = BELOW_PROMPT + self.menu.len() + 1;
        self.terminal
            .feed_static_bytes(format!("\r\x1b[2C\x1b[{up}A").as_bytes());
    }

    fn draw_again(&self) {
        let rows = usize::from(self.terminal.rows);
        let frame = self.frame();
        let shown = frame[frame.len().saturating_sub(rows)..].join("\r\n");
        let erase = "\x1b[2K\x1b[1B".repeat(rows);
        self.terminal
            .feed_static_bytes(format!("\x1b[H{erase}\x1b[H{shown}").as_bytes());
        self.go_to_prompt();
    }

    fn resize(&mut self, how: Resize, rows: u16, cols: u16) {
        how.apply(&mut self.terminal, rows, cols);
        self.draw_again();
    }

    /// The rows of the answer that are lost, and those that are there more than one time.
    fn lost_and_doubled(&self) -> (usize, usize) {
        lost_and_doubled(&all_rows(&self.terminal), &self.talk)
    }
}
