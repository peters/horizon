//! The parts that the tests of a clear share.

mod keep;
mod mark;
mod output;
mod readers;
mod recordings;
mod size;

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Cursor, Dimensions as _, Row};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use horizon_pty_tap::frames::{self, Frame, Hello};

use super::{ClearMark, clear_marker};
use crate::agent_work::{WORK_KIND_CLAUDE, WORK_KIND_ENV, WORK_OWNER_ENV};
use crate::terminal::{Terminal, TerminalSpawnOptions};
use crate::{ConversationScrollTracker, extract_grid_snapshot};

/// The launch owner of the programs in these tests.
const OWNER: &str = "test";
const HISTORY: usize = 2_000;
/// A step that needs longer than this never ends.
const BOUND: Duration = Duration::from_secs(20);
/// The link of the mark in a [`Grid`], in the place of the link of its terminal.
const MARK: &str = "mark";

fn marker() -> String {
    clear_marker(OWNER).expect("the owner is a name")
}

fn plain(rows: u16, cols: u16) -> Terminal {
    Terminal::new_static(rows, cols, HISTORY, true, b"", false)
}

/// One line of output for each number in `rows`.
fn numbered(rows: std::ops::Range<usize>) -> String {
    let lines: Vec<String> = rows.map(|row| format!("row {row}\r\n")).collect();
    lines.concat()
}

/// All cells of a terminal and what its program can change of the screen, without the parts of a link that no two
/// terminals share.
#[derive(Clone, PartialEq)]
struct Grid {
    history: Vec<Row<Cell>>,
    screen: Vec<Row<Cell>>,
    cursor: Cursor<Cell>,
    saved_cursor: Cursor<Cell>,
    mode: TermMode,
}

impl Grid {
    fn of(terminal: &Terminal) -> Self {
        let term = terminal.term.lock();
        let grid = term.grid();
        let own = terminal.clear_mark.link();
        let row = |line: i32| {
            let mut row = grid[Line(line)].clone();
            row[..].iter_mut().for_each(|cell| share_link(cell, own));
            row
        };
        let cursor = |cursor: &Cursor<Cell>| {
            let mut cursor = cursor.clone();
            share_link(&mut cursor.template, own);
            cursor
        };
        let history = i32::try_from(grid.history_size()).expect("a small history");
        let rows = i32::try_from(term.screen_lines()).expect("a small screen");
        Self {
            history: (-history..0).map(row).collect(),
            screen: (0..rows).map(row).collect(),
            cursor: cursor(&grid.cursor),
            saved_cursor: cursor(&grid.saved_cursor),
            mode: *term.mode(),
        }
    }

    /// The history of this grid after a clear, with room for all rows.
    fn history_after_clear(&self) -> Vec<Row<Cell>> {
        let filled = self
            .screen
            .iter()
            .rposition(|row| !row.is_clear())
            .map_or(0, |last| last + 1);
        let mut rows = self.history.clone();
        rows.extend_from_slice(&self.screen[..filled]);
        if filled > 0
            && let Some(cell) = rows.last_mut().and_then(|row| row.last_mut())
        {
            cell.flags.remove(Flags::WRAPLINE);
        }
        rows.extend(mark_rows(self.screen[0].len()));
        rows
    }

    /// The number of whole marks. A mark has more rows when the terminal is narrower than its text.
    fn marks(&self) -> usize {
        let rows = [self.history.as_slice(), &self.screen].concat();
        let mark = mark_rows(self.screen[0].len());
        rows.windows(mark.len()).filter(|rows| *rows == mark).count()
    }

    /// Whether a cell on the screen is a part of a mark.
    fn has_mark_in_view(&self) -> bool {
        let mut cells = self.screen.iter().flat_map(|row| &row[..]);
        cells.any(|cell| cell.hyperlink().is_some_and(|link| link.uri() == MARK))
    }
}

/// The links of one terminal have numbers that another terminal does not have.
fn share_link(cell: &mut Cell, own_mark: &str) {
    let Some(link) = cell.hyperlink() else { return };
    let uri = if link.uri() == own_mark { MARK } else { link.uri() };
    cell.set_hyperlink(Some(Hyperlink::new(Some("shared"), uri.to_owned())));
}

/// Whether `row` is a whole mark.
fn is_mark(row: &Row<Cell>) -> bool {
    mark_rows(row.len()) == [row.clone()]
}

/// The rows that a program gets when it prints the text of the mark with its link on a new line.
fn mark_rows(columns: usize) -> Vec<Row<Cell>> {
    let mut cells: Vec<Cell> = ClearMark::TEXT
        .chars()
        .map(|character| {
            let mut cell = Cell {
                c: character,
                ..Cell::default()
            };
            cell.set_hyperlink(Some(Hyperlink::new(Some("shared"), MARK.to_owned())));
            cell
        })
        .collect();
    let last = (cells.len() - 1) / columns;
    cells.resize((last + 1) * columns, Cell::default());
    let mut rows: Vec<Row<Cell>> = cells
        .chunks(columns)
        .map(|cells| Row::from_vec(cells.to_vec(), columns))
        .collect();
    for row in &mut rows[..last] {
        row[..][columns - 1].flags.insert(Flags::WRAPLINE);
    }
    rows
}

fn text(row: &Row<Cell>) -> String {
    let text: String = row[..].iter().map(|cell| cell.c).collect();
    text.trim_end().to_owned()
}

fn texts(rows: &[Row<Cell>]) -> Vec<String> {
    rows.iter().map(text).collect()
}

/// The text of each line, with the rows of a wrapped line joined.
fn lines(terminal: &Terminal) -> Vec<String> {
    extract_grid_snapshot(terminal, &mut ConversationScrollTracker::default())
        .into_terminal_lines()
        .lines
        .iter()
        .map(|line| line.text.trim_end().to_owned())
        .collect()
}

/// Compare the text first, because a difference in it is readable.
#[track_caller]
fn assert_rows(got: &[Row<Cell>], wanted: &[Row<Cell>], what: &str) {
    assert_eq!(texts(got), texts(wanted), "{what}");
    for (at, (got, wanted)) in got.iter().zip(wanted).enumerate() {
        assert!(
            got == wanted,
            "{what}: row {at} has other cells: {got:?} and not {wanted:?}"
        );
    }
}

#[track_caller]
fn assert_same_screen(got: &Grid, wanted: &Grid, what: &str) {
    assert_rows(&got.screen, &wanted.screen, what);
    assert_eq!(got.cursor, wanted.cursor, "{what}: the cursor");
    assert_eq!(got.saved_cursor, wanted.saved_cursor, "{what}: the saved cursor");
    assert_eq!(got.mode, wanted.mode, "{what}: the modes");
}

#[track_caller]
fn assert_same_grid(got: &Grid, wanted: &Grid, what: &str) {
    assert_rows(&got.history, &wanted.history, what);
    assert_same_screen(got, wanted, what);
}

fn options(rows: u16, cols: u16, env: HashMap<String, String>) -> TerminalSpawnOptions {
    TerminalSpawnOptions {
        program: String::new(),
        args: Vec::new(),
        cwd: None,
        rows,
        cols,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: HISTORY,
        window_id: 11,
        replay_bytes: Vec::new(),
        env,
        kitty_keyboard: true,
    }
}

/// The launch environment of a Claude Code program with the launch owner `owner`.
fn launch_of(owner: &str) -> HashMap<String, String> {
    HashMap::from([
        (WORK_KIND_ENV.to_owned(), WORK_KIND_CLAUDE.to_owned()),
        (WORK_OWNER_ENV.to_owned(), owner.to_owned()),
    ])
}

/// The holder end of the link of a panel, which gives the test each byte of the output.
struct Program {
    link: UnixStream,
}

impl Program {
    /// Attach a terminal to a program that printed `saved` before.
    fn attach(options: TerminalSpawnOptions, saved: &[u8]) -> (Self, Terminal) {
        let (link, panel) = UnixStream::pair().expect("a socket pair");
        let hello = Hello {
            pid: std::process::id(),
            start_time: None,
            ring_len: u32::try_from(saved.len()).expect("a short output"),
        };
        let terminal = Terminal::spawn_attached(options, panel, hello, saved.to_vec(), Duration::ZERO)
            .expect("a terminal attaches");
        (Self { link }, terminal)
    }

    /// Send `output` in one frame, which one read of the event loop takes.
    fn print(&mut self, output: impl AsRef<[u8]>) {
        frames::write(&mut self.link, &Frame::Output(output.as_ref().to_vec())).expect("the panel reads");
    }

    /// End the program in the same write as its last `output`.
    fn end_with(mut self, output: impl AsRef<[u8]>) {
        let mut last = Vec::new();
        frames::write(&mut last, &Frame::Output(output.as_ref().to_vec())).expect("a frame in memory");
        frames::write(&mut last, &Frame::Exit(Some(0))).expect("a frame in memory");
        std::io::Write::write_all(&mut self.link, &last).expect("the panel reads");
        // The panel closes the link after the exit frame.
        let _ = std::io::Read::read_to_end(&mut self.link, &mut Vec::new());
    }
}

/// Wait until the screen of `terminal` shows `wanted`.
#[track_caller]
fn wait_for_text(terminal: &Terminal, wanted: &str) {
    wait_until(terminal, wanted, |grid| {
        texts(&grid.screen).iter().any(|row| row.contains(wanted))
    });
}

#[track_caller]
fn wait_until(terminal: &Terminal, what: &str, mut condition: impl FnMut(&Grid) -> bool) {
    let deadline = Instant::now() + BOUND;
    loop {
        let grid = Grid::of(terminal);
        if condition(&grid) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "waited for {what}, the screen has {:#?}",
            texts(&grid.screen)
        );
        thread::sleep(Duration::from_millis(2));
    }
}
