//! What the readers of a terminal see when it gets lower.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use horizon_conversation::BlockBody;
use horizon_sync_protocol::{PanelMirrorState, RetentionPolicy};

use super::{COLS, HISTORY, Program, ROWS, Resize, all_rows, numbered, rows_of};
use crate::panel::{PanelId, PanelKind};
use crate::terminal::{GridScrollTracker, SyncMirrorHandle, Terminal};
use crate::{
    ConversationScrollTracker, ConversationSource, ConversationWorker, TrackerTransition, extract_grid_snapshot,
};

/// Each line of `terminal` with its ID.
fn read(terminal: &Terminal, tracker: &mut ConversationScrollTracker) -> BTreeMap<u64, String> {
    let lines = extract_grid_snapshot(terminal, tracker).into_terminal_lines();
    let texts = lines.lines.iter().map(|line| line.text.trim_end().to_owned());
    (lines.base_line..).zip(texts).collect()
}

#[test]
fn each_line_keeps_its_id() {
    for talk in [3, 9, 60] {
        let mut program = Program::new(ROWS, COLS, numbered(0..talk));
        let mut tracker = ConversationScrollTracker::default();
        let before = read(&program.terminal, &mut tracker);

        for rows in [ROWS - 2, ROWS - 5, ROWS, ROWS - 2] {
            program.terminal.resize_test_grid(rows, COLS);
            let at_once = read(&program.terminal, &mut tracker);
            assert_eq!(tracker.last_transition(), TrackerTransition::Continuous);
            program.draw_again();
            let drawn = read(&program.terminal, &mut tracker);
            assert_eq!(tracker.last_transition(), TrackerTransition::Continuous);
            for (id, text) in &before {
                assert_eq!(at_once.get(id), Some(text), "{talk} rows, {rows} rows high, line {id}");
                assert_eq!(drawn.get(id), Some(text), "{talk} rows, {rows} rows high, line {id}");
            }
        }
    }
}

#[test]
fn a_mark_of_the_person_stays_on_the_line_that_it_marks() {
    let marked = |terminal: &Terminal| {
        let mut rows = Vec::new();
        terminal.line_mark_rows(&mut rows);
        let all = all_rows(terminal);
        rows.into_iter().map(|row| all[row].clone()).collect::<Vec<_>>()
    };
    for size in [
        (ROWS - 2, COLS),
        (ROWS - 6, COLS),
        (ROWS - 3, COLS - 3),
        (ROWS - 4, COLS + 5),
    ] {
        let mut terminal = super::plain(ROWS, COLS);
        let mut commands = Vec::new();
        for command in 0..6 {
            let line = format!("$ command {command}");
            terminal.feed_static_bytes(line.as_bytes());
            terminal.note_test_line_mark_input(format!("command {command}\r").as_bytes());
            terminal.feed_static_bytes(b"\r\nits output\r\n");
            commands.push(line);
        }
        terminal.feed_static_bytes(b"> \r\n---\r\nstatus\x1b[2A");
        assert_eq!(marked(&terminal), commands);

        terminal.resize_test_grid(size.0, size.1);

        assert_eq!(marked(&terminal), commands, "{size:?}");
    }
}

/// An away device that gets each change of a terminal.
struct Away {
    exported: GridScrollTracker,
    sent: (u64, u64, u64),
    state: PanelMirrorState,
    terminal: Terminal,
    handle: SyncMirrorHandle,
}

impl Away {
    fn new() -> Self {
        let (terminal, handle) = Terminal::spawn_synced_mirror(ROWS, COLS, HISTORY);
        Self {
            exported: GridScrollTracker::default(),
            sent: (0, 0, 0),
            state: PanelMirrorState::with_retention("home", "panel", RetentionPolicy::new(HISTORY, usize::MAX)),
            terminal,
            handle,
        }
    }

    fn follow(&mut self, home: &Terminal) {
        let (batches, sent, screen) = home
            .sync_handle()
            .export_step("home", "panel", &mut self.exported, self.sent);
        for batch in &batches {
            let _ = self.state.apply_line_log_batch(batch);
        }
        if let Some(screen) = &screen {
            let _ = self.state.apply_screen_snapshot(screen);
            self.sent.2 = screen.screen_rev;
        }
        self.sent = (self.exported.epoch, sent, self.sent.2);
        // `false` tells only that the away device has this state already.
        let _ = self.handle.apply_mirror_state(&self.state);
    }
}

#[test]
fn sync_an_away_device_has_the_rows_of_its_home_at_each_size() {
    for follows_each_step in [true, false] {
        for low in [
            (ROWS - 2, COLS),
            (ROWS - 7, COLS),
            (ROWS - 3, COLS - 3),
            (ROWS - 3, COLS + 5),
        ] {
            let mut home = Program::new(ROWS, COLS, numbered(0..60));
            let mut away = Away::new();
            away.follow(&home.terminal);
            for (rows, cols) in [low, (ROWS, COLS), low, (ROWS, COLS)] {
                home.terminal.resize_test_grid(rows, cols);
                if follows_each_step {
                    away.follow(&home.terminal);
                    assert_eq!(
                        rows_of(&away.terminal),
                        rows_of(&home.terminal),
                        "{rows} rows of {cols} cells"
                    );
                }
                home.draw_again();
                away.follow(&home.terminal);
                assert_eq!(
                    rows_of(&away.terminal),
                    rows_of(&home.terminal),
                    "{rows} rows of {cols} cells"
                );
            }
        }
    }
}

/// The text of each block that the Conversation view shows.
pub(super) fn conversation(terminal: &Terminal) -> String {
    let worker = ConversationWorker::new();
    let mut source = ConversationSource::new(PanelId(9_337), PanelKind::Claude);
    source.update_at(terminal, &worker, true, true, Instant::now());
    assert!(worker.wait_until_idle(Duration::from_secs(20)), "the reader is ready");
    source.poll();
    let view = source.history_view().expect("a conversation");
    let bodies: Vec<&BlockBody> = view.document.blocks.iter().map(|block| &block.body).collect();
    format!("{bodies:?}")
}

/// An answer of the rows 10 to 39 in the look of Claude Code.
fn answer() -> Vec<String> {
    let mut talk = vec!["\u{276f} a question".to_owned(), String::new()];
    talk.extend(numbered(10..40).iter().enumerate().map(|(at, row)| {
        let start = if at == 0 { "\u{25cf}" } else { " " };
        format!("{start} - {row}")
    }));
    talk
}

/// The number of times that the Conversation view shows each row of [`answer`].
fn times_shown(program: &Program) -> Vec<usize> {
    let shown = conversation(&program.terminal);
    numbered(10..40)
        .iter()
        .map(|row| shown.matches(row.as_str()).count())
        .collect()
}

#[test]
fn the_conversation_shows_each_row_one_time() {
    let mut program = Program::new(ROWS, COLS, answer());
    for (rows, cols) in [(ROWS - 3, COLS), (ROWS, COLS), (ROWS - 3, COLS - 3), (ROWS, COLS)] {
        program.resize(Resize::Keeping, rows, cols);
        assert_eq!(times_shown(&program), vec![1; 30], "{rows} rows of {cols} cells");
    }
}

#[test]
fn the_conversation_shows_a_doubled_row_two_times() {
    let mut program = Program::new(ROWS, COLS, answer());
    program.open_menu(2);
    program.terminal.resize_test_grid(ROWS - 2, COLS);
    program.menu.clear();
    program.draw_again();
    assert_eq!(program.lost_and_doubled(), (0, 2));
    let twice = times_shown(&program).iter().filter(|times| **times == 2).count();
    assert_eq!(twice, 2);
}
