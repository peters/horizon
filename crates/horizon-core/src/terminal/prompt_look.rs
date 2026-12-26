//! One look at the live screen for a decision menu.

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
    let grid = term.grid();
    if term.mode().contains(TermMode::ALT_SCREEN) || grid.columns().saturating_mul(grid.screen_lines()) > MAX_CELLS {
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
