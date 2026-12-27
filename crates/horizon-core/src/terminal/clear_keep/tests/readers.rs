//! What the readers of a terminal see when Horizon keeps the rows of a cleared screen.

use std::collections::BTreeMap;

use horizon_sync_protocol::{PanelMirrorState, RetentionPolicy};

use super::{ClearMark, Grid, HISTORY, numbered, plain, texts};
use crate::terminal::{GridScrollTracker, Terminal};
use crate::{ConversationScrollTracker, TrackerTransition, extract_grid_snapshot};

const ROWS: u16 = 8;
const COLS: u16 = 24;

/// Each line of `terminal` with its ID, and how the tracker came to it.
pub(super) fn read(
    terminal: &Terminal,
    tracker: &mut ConversationScrollTracker,
) -> (BTreeMap<u64, String>, TrackerTransition) {
    let snapshot = extract_grid_snapshot(terminal, tracker);
    let transition = tracker.last_transition();
    let lines = snapshot.into_terminal_lines();
    let numbered = (lines.base_line..).zip(lines.lines.iter().map(|line| line.text.trim_end().to_owned()));
    (numbered.collect(), transition)
}

#[test]
fn each_line_keeps_its_id_when_its_row_goes_into_the_history() {
    let wrapped = "a paragraph that is longer than one row of this terminal";
    for limit in [HISTORY, 30, 12] {
        for rows in [0, 5, 60] {
            let terminal = Terminal::new_static(ROWS, COLS, limit, true, b"", false);
            let talk = numbered(0..rows);
            terminal.feed_static_bytes(format!("{talk}{wrapped}\r\nlast").as_bytes());
            let mut tracker = ConversationScrollTracker::default();
            let (before, _) = read(&terminal, &mut tracker);

            terminal.clear_for_test();
            let (after, transition) = read(&terminal, &mut tracker);

            let what = format!("a history of {limit} rows, {rows} rows before");
            assert_eq!(transition, TrackerTransition::Continuous, "{what}");
            let mark = *before.keys().next_back().expect("the last line") + 1;
            assert_eq!(after.get(&mark).map(String::as_str), Some(ClearMark::TEXT), "{what}");
            for (id, text) in &before {
                assert!(
                    after.get(id).is_none_or(|now| now == text),
                    "{what}: line {id} has other text"
                );
            }
            assert!(
                before.keys().next_back().is_some_and(|last| after.contains_key(last)),
                "{what}"
            );

            terminal.feed_static_bytes(b"\x1b[H\x1b[Jnew talk\r\n");
            let (cleared, transition) = read(&terminal, &mut tracker);
            assert_eq!(transition, TrackerTransition::Continuous, "{what}");
            assert_eq!(cleared.get(&mark).map(String::as_str), Some(ClearMark::TEXT), "{what}");
            assert_eq!(cleared.get(&(mark + 1)).map(String::as_str), Some("new talk"), "{what}");
            let (fresh, _) = read(&terminal, &mut ConversationScrollTracker::default());
            assert!(
                cleared.values().eq(fresh.values()),
                "{what}: a new reader reads the same lines"
            );
        }
    }
}

/// The text of each row that has a mark of the person.
pub(super) fn marked(terminal: &Terminal) -> Vec<String> {
    let mut rows = Vec::new();
    terminal.line_mark_rows(&mut rows);
    let grid = Grid::of(terminal);
    let all = [texts(&grid.history), texts(&grid.screen)].concat();
    rows.into_iter().map(|row| all[row].clone()).collect()
}

#[test]
fn a_mark_of_the_person_stays_on_the_line_that_it_marks() {
    let terminal = plain(ROWS, COLS);
    let mut commands = Vec::new();
    for command in 0..6 {
        let line = format!("$ command {command}");
        terminal.feed_static_bytes(line.as_bytes());
        terminal.note_test_line_mark_input(format!("command {command}\r").as_bytes());
        terminal.feed_static_bytes(b"\r\nits output\r\n");
        commands.push(line);
    }
    assert_eq!(marked(&terminal), commands);
    let history = Grid::of(&terminal).history.len();

    terminal.clear_for_test();

    assert_eq!(marked(&terminal), commands);
    let mut rows = Vec::new();
    terminal.line_mark_rows(&mut rows);
    assert!(
        rows.iter().all(|row| *row < history + usize::from(ROWS)),
        "above the copy: {rows:?}"
    );
    terminal.feed_static_bytes(b"\x1b[H\x1b[Jnew talk\r\n");
    assert_eq!(marked(&terminal), commands);
}

/// An away device that gets each change of `terminal`.
pub(super) struct Away {
    exported: GridScrollTracker,
    sent: (u64, u64, u64),
    state: PanelMirrorState,
    pub(super) terminal: Terminal,
    handle: crate::terminal::SyncMirrorHandle,
}

impl Away {
    pub(super) fn new() -> Self {
        let (terminal, handle) = Terminal::spawn_synced_mirror(ROWS, COLS, HISTORY);
        Self {
            exported: GridScrollTracker::default(),
            sent: (0, 0, 0),
            state: PanelMirrorState::with_retention("home", "panel", RetentionPolicy::new(HISTORY, usize::MAX)),
            terminal,
            handle,
        }
    }

    /// Send the changes and return the first line number of each batch.
    pub(super) fn follow(&mut self, home: &Terminal) -> Vec<u64> {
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
        assert!(self.handle.apply_mirror_state(&self.state));
        batches.iter().map(|batch| batch.start_line_no).collect()
    }
}

#[test]
fn sync_an_away_device_gets_the_kept_rows_and_the_mark() {
    let home = plain(ROWS, COLS);
    let talk = numbered(0..20);
    home.feed_static_bytes(format!("{talk}\x1b[32mlast\x1b[0m").as_bytes());
    let mut away = Away::new();
    away.follow(&home);
    let sent = away.sent;

    home.clear_for_test();
    let batches = away.follow(&home);
    assert_eq!(batches, [sent.1], "only the new rows of the history go out");
    assert_eq!(away.sent.0, sent.0, "the epoch stays");
    home.feed_static_bytes(b"\x1b[H\x1b[Jnew talk\r\n");
    away.follow(&home);

    let (wanted, got) = (Grid::of(&home), Grid::of(&away.terminal));
    assert_eq!(texts(&got.history), texts(&wanted.history));
    assert_eq!(texts(&got.screen), texts(&wanted.screen));
    let links = |grid: &Grid| {
        let mark = grid.history.last().expect("the mark");
        mark[..].iter().filter(|cell| cell.hyperlink().is_some()).count()
    };
    assert_eq!(
        (links(&got), links(&wanted)),
        (ClearMark::TEXT.len(), ClearMark::TEXT.len())
    );
}
