//! One look at the live screen for a decision menu, and the rows of the live screen.

use std::time::{Duration, Instant};

use alacritty_terminal::term::cell::Flags;

use super::{
    Column, Dimensions, FairMutex, OutputWakeState, SyncTerminalHandle, Term, TermMode, Terminal, TerminalEventProxy,
};
use crate::search::append_cell_text;

/// The mutex of the grid has no lock with a time limit, so a look tries again after this time.
const LOCK_STEP: Duration = Duration::from_millis(1);
const MAX_CELLS: usize = 32_768;

/// The live screen and the title that belongs to it.
pub(crate) struct PromptScreen {
    pub(crate) rows: Vec<String>,
    pub(crate) columns: usize,
    pub(crate) title: String,
}

/// The rows of the live screen from its first to its last row, without its history.
pub(crate) struct ScreenRows {
    pub(crate) rows: Vec<String>,
    pub(crate) columns: usize,
    pub(crate) is_alternate: bool,
    /// The row of the cursor, when the program shows it.
    pub(crate) cursor_row: Option<usize>,
}

pub(crate) enum PromptLook {
    /// Another thread held the grid. The look says nothing about the screen.
    Busy,
    /// The screen cannot be a decision menu: ambiguous text, a large grid or the alternate screen.
    Unreadable,
    Shown(PromptScreen),
}

/// The parser holds the lock of the grid while it changes the title, so the rows and the title fit together.
fn look(term: &FairMutex<Term<TerminalEventProxy>>, wake: &OutputWakeState, limit: Duration) -> PromptLook {
    let started = Instant::now();
    let term = loop {
        if let Some(term) = term.try_lock_unfair() {
            break term;
        }
        if started.elapsed() >= limit {
            return PromptLook::Busy;
        }
        std::thread::sleep(LOCK_STEP);
    };
    match rows(&term) {
        Some(rows) => PromptLook::Shown(PromptScreen {
            rows,
            columns: term.grid().columns(),
            title: wake.title(),
        }),
        None => PromptLook::Unreadable,
    }
}

/// The live screen, not the part of the history that a person looks at.
fn rows(term: &Term<TerminalEventProxy>) -> Option<Vec<String>> {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    readable_rows(term, MAX_CELLS)
}

/// The rows of the active screen. `None`: the screen has ambiguous text or more than `max_cells` cells.
fn readable_rows(term: &Term<TerminalEventProxy>, max_cells: usize) -> Option<Vec<String>> {
    let grid = term.grid();
    if grid.columns().saturating_mul(grid.screen_lines()) > max_cells {
        return None;
    }
    let mut lines = Vec::with_capacity(grid.screen_lines());
    for row in 0..grid.screen_lines() {
        let line = &grid[alacritty_terminal::index::Line(i32::try_from(row).ok()?)];
        let (mut text, mut columns) = (String::new(), 0);
        for column in 0..grid.columns() {
            let cell = &line[Column(column)];
            if cell.flags.contains(Flags::HIDDEN)
                || cell
                    .zerowidth()
                    .is_some_and(|chars| chars.len() > crate::CONVERSATION_MAX_COMBINING_SCALARS)
            {
                return None;
            }
            append_cell_text(&mut text, &mut columns, column, cell);
        }
        lines.push(text);
    }
    Some(lines)
}

impl Terminal {
    /// A look that never waits, for each pass of the window.
    pub(crate) fn prompt_look(&self) -> PromptLook {
        look(&self.term, &self.output_wake, Duration::ZERO)
    }

    /// Take `title` as the program sets it. A mirror ignores the title in the bytes that it draws.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_program_title_for_test(&self, title: &str) {
        self.output_wake.note_title(Some(title));
        self.output_wake.wake_on_title();
    }

    /// The process and its counted inputs, see [`OutputWakeState::input_count`].
    pub(crate) fn prompt_inputs(&self) -> (u64, u64) {
        self.output_wake.prompt_inputs()
    }
}

impl SyncTerminalHandle {
    /// A look that waits at most `limit` for the grid.
    pub(crate) fn prompt_look(&self, limit: Duration) -> PromptLook {
        look(self.grid(), &self.output_wake, limit)
    }

    /// The rows of the ordinary or the alternate screen, whichever is open. `None`: its rows are not readable.
    pub(crate) fn live_screen_rows(&self) -> Option<ScreenRows> {
        let term = self.grid().lock();
        Some(ScreenRows {
            rows: readable_rows(&term, crate::CONVERSATION_MAX_LOCK_CELLS)?,
            columns: term.grid().columns(),
            is_alternate: term.mode().contains(TermMode::ALT_SCREEN),
            cursor_row: term
                .mode()
                .contains(TermMode::SHOW_CURSOR)
                .then(|| usize::try_from(term.grid().cursor.point.line.0).ok())
                .flatten(),
        })
    }

    pub(crate) fn prompt_inputs(&self) -> (u64, u64) {
        self.output_wake.prompt_inputs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TITLE: &[u8] = b"\x1b]0;[ ! ] Action Required | Badge\x07";

    fn terminal(replay: &[u8]) -> Terminal {
        Terminal::new_static(4, 20, 10, false, replay, false)
    }

    fn title(terminal: &Terminal) -> String {
        match terminal.prompt_look() {
            PromptLook::Shown(screen) => screen.title,
            PromptLook::Busy | PromptLook::Unreadable => panic!("no rows"),
        }
    }

    #[test]
    fn a_look_reads_the_title_that_the_program_set_last_before_the_window_does() {
        let mut terminal = terminal(b"");
        let before = terminal.prompt_generation();
        terminal.feed_static_bytes(TITLE);
        assert_eq!(title(&terminal), "[ ! ] Action Required | Badge");
        assert_ne!(terminal.prompt_generation(), before);
        assert_eq!(terminal.title(), "", "the window reads its events later");
        let _ = terminal.process_events();
        assert_eq!(terminal.title(), title(&terminal));
        terminal.feed_static_bytes(b"\x1b]0;Badge\x07");
        assert_eq!(title(&terminal), "Badge");
    }

    #[test]
    fn a_restored_title_stays_until_the_program_sets_one() {
        let restored = terminal(TITLE);
        assert_eq!(title(&restored), restored.title());

        let mut kept = terminal(b"");
        kept.keep_title("Old");
        assert_eq!(title(&kept), "Old");
        let mut faster = terminal(b"");
        faster.feed_static_bytes(b"\x1b]0;New\x07");
        faster.keep_title("Old");
        assert_eq!(title(&faster), "New");
    }

    #[test]
    fn the_live_rows_are_those_of_the_open_screen_without_its_history() {
        fn read(handle: &SyncTerminalHandle) -> (Vec<String>, usize, bool) {
            let screen = handle.live_screen_rows().expect("the rows are readable");
            let rows = screen.rows.iter().map(|row| row.trim_end().to_owned()).collect();
            (rows, screen.columns, screen.is_alternate)
        }
        let terminal = terminal(b"history\r\none\r\ntwo\r\nthree\r\n");
        let handle = terminal.sync_handle();
        let ordinary = (["one", "two", "three", ""].map(str::to_owned).to_vec(), 20, false);
        assert_eq!(read(&handle), ordinary);
        terminal.feed_static_bytes(b"\x1b[?1049h\x1b[Htitle\r\nrow");
        let alternate = (["title", "row", "", ""].map(str::to_owned).to_vec(), 20, true);
        assert_eq!(read(&handle), alternate);
        terminal.feed_static_bytes(b"\x1b[8msecret");
        assert!(handle.live_screen_rows().is_none(), "hidden text is not readable");
        terminal.feed_static_bytes(b"\x1b[?1049l");
        assert_eq!(read(&handle), ordinary);
    }

    #[test]
    fn the_live_rows_name_the_row_of_the_cursor_only_while_the_program_shows_it() {
        let terminal = terminal(b"history\r\none\r\ntwo\r\nthree\r\nfour");
        let handle = terminal.sync_handle();
        let cursor_row = || handle.live_screen_rows().expect("the rows are readable").cursor_row;
        assert_eq!(cursor_row(), Some(3));
        terminal.feed_static_bytes(b"\x1b[2;1H");
        assert_eq!(cursor_row(), Some(1));
        terminal.feed_static_bytes(b"\x1b[?25l\x1b[3;1H");
        assert_eq!(cursor_row(), None);
        terminal.feed_static_bytes(b"\x1b[?25h");
        assert_eq!(cursor_row(), Some(2));
    }

    #[test]
    fn a_held_grid_is_no_statement_about_the_screen() {
        let terminal = terminal(b"menu");
        let handle = terminal.sync_handle();
        let held = handle.lock_for_test();
        assert!(matches!(terminal.prompt_look(), PromptLook::Busy));
        assert!(matches!(handle.prompt_look(Duration::from_millis(5)), PromptLook::Busy));
        drop(held);
        assert!(matches!(terminal.prompt_look(), PromptLook::Shown(_)));
        terminal.feed_static_bytes(b"\x1b[?1049h");
        assert!(matches!(terminal.prompt_look(), PromptLook::Unreadable));
    }
}
