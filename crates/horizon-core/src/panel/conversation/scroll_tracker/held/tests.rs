use std::fmt::Write as _;
use std::sync::Arc;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi;

use super::{ConversationScrollTracker, Place, copy_slice};
use crate::panel::conversation::extract::{conversation_lock_row_budget, extract_grid_snapshot_from_term};
use crate::panel::conversation::scroll_tracker::TrackerTransition;
use crate::panel::conversation::tests::SimpleDims;

const NEWEST: Place = Place {
    distance: 1,
    address: None,
};

struct Screen {
    term: FairMutex<Term<VoidListener>>,
    parser: ansi::Processor,
}

impl Screen {
    fn new(rows: usize, cols: usize, scrollback: usize) -> Self {
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        Self {
            term: FairMutex::new(Term::new(config, &SimpleDims { rows, cols }, VoidListener)),
            parser: ansi::Processor::new(),
        }
    }

    fn write(&mut self, text: &str) {
        self.parser.advance(&mut *self.term.lock(), text.as_bytes());
    }

    fn resize(&self, rows: usize, cols: usize) {
        self.term.lock().resize(SimpleDims { rows, cols });
    }

    fn snapshot(&self, tracker: &mut ConversationScrollTracker) -> Vec<String> {
        let snapshot = extract_grid_snapshot_from_term(&self.term.lock(), tracker);
        let lines = snapshot.into_terminal_lines().lines;
        lines.into_iter().map(|line| line.text).collect()
    }

    /// The text that a tracker without a past reads now.
    fn fresh_text(&self) -> Vec<String> {
        self.snapshot(&mut ConversationScrollTracker::default())
    }
}

/// Rows of text with a blank row after each of them.
fn rows(name: &str, range: std::ops::Range<usize>) -> String {
    let mut text = String::new();
    for row in range {
        if row % 2 == 0 {
            let _ = write!(text, "{name} row {row:05}");
        }
        text.push_str("\r\n");
    }
    text
}

/// A terminal with `count` rows of output, and the tracker of a panel that read them.
fn held_after(mut screen: Screen, count: usize) -> (Screen, ConversationScrollTracker) {
    let mut held = ConversationScrollTracker::default();
    screen.write(&rows("first", 0..count));
    screen.snapshot(&mut held);
    (screen, held)
}

/// The terminal writes its complete row storage again. The address of the newest cached row then
/// has another blank row, and the rows above it are new.
#[test]
fn held_rows_are_refused_in_each_place_where_a_snapshot_would_show_old_text() {
    let (mut screen, held) = held_after(Screen::new(10, 40, 50), 201);
    let mut old_text = 0;
    for new_rows in 0..1_100 {
        let matches = held.matches_terminal(&screen.term);
        let mut next = held.clone();
        let is_current = screen.snapshot(&mut next) == screen.fresh_text();
        assert!(is_current || !matches, "old text after {new_rows} new rows");
        if matches {
            assert_eq!(next.last_transition(), TrackerTransition::Continuous);
        }
        if new_rows < 50 {
            assert!(matches, "the terminal has cached rows after {new_rows} new rows");
        }
        old_text += usize::from(!is_current);
        // The text rows are now where the blank ones were, one storage length later.
        screen.write(&rows("second", new_rows + 1..new_rows + 2));
    }
    assert!(old_text > 0, "no snapshot took old rows, so this test shows nothing");
}

/// A taller window takes rows back from the history. That snapshot reads no history row.
#[test]
fn held_rows_are_refused_when_other_text_has_the_same_size_and_the_window_grows() {
    let (mut screen, held) = held_after(Screen::new(10, 40, 5_000), 400);
    screen.write(&format!("\x1b[2J\x1b[3J\x1b[H{}", rows("second", 0..400)));
    screen.resize(15, 40);
    assert!(
        screen
            .snapshot(&mut held.clone())
            .iter()
            .any(|line| line.contains("first"))
    );
    assert!(!held.matches_terminal(&screen.term));
}

#[test]
fn held_rows_continue_when_the_terminal_still_has_them() {
    type Change = fn(&mut Screen);
    let cases: [(&str, usize, Change, bool); 9] = [
        ("no output", 5_000, |_| {}, true),
        ("some rows", 5_000, |screen| screen.write(&rows("second", 0..30)), true),
        (
            "some rows at the scrollback limit",
            200,
            |screen| screen.write(&rows("second", 0..30)),
            true,
        ),
        ("a taller window", 5_000, |screen| screen.resize(15, 40), true),
        ("a lower window", 5_000, |screen| screen.resize(6, 40), true),
        ("another width", 5_000, |screen| screen.resize(10, 30), true),
        (
            "a cleared terminal",
            5_000,
            |screen| screen.write("\x1b[2J\x1b[3J\x1b[H"),
            false,
        ),
        (
            "all rows gone",
            200,
            |screen| screen.write(&rows("second", 0..300)),
            false,
        ),
        (
            "the alternate screen",
            5_000,
            |screen| screen.write("\x1b[?1049h"),
            false,
        ),
    ];
    for (name, scrollback, change, expected) in cases {
        let (mut screen, held) = held_after(Screen::new(10, 40, scrollback), 401);
        change(&mut screen);
        assert_eq!(held.matches_terminal(&screen.term), expected, "{name}");
        if expected {
            assert_eq!(screen.snapshot(&mut held.clone()), screen.fresh_text(), "{name}");
        }
    }
}

/// A wide terminal has more cached rows than one lock hold can read.
#[test]
fn held_rows_are_compared_in_more_than_one_lock_hold() {
    let cols = 400;
    let budget = conversation_lock_row_budget(cols);
    let (mut screen, mut held) = held_after(Screen::new(10, cols, 5_000), 100);
    for start in 1..=8 {
        screen.write(&rows("first", start * 100..(start + 1) * 100));
        screen.snapshot(&mut held);
    }
    let cached = held.cached_history_len();
    assert!(cached > 3 * budget, "{cached} rows, {budget} for each lock hold");
    assert!(held.matches_terminal(&screen.term));

    for index in [0, 1, cached / 2, cached - budget, cached - 2, cached - 1] {
        let mut other = held.clone();
        Arc::make_mut(&mut other.cached_history[index]).text.push('x');
        assert!(!other.matches_terminal(&screen.term), "row {index} is another one");
    }
}

#[test]
fn slice_starts_at_the_same_row_after_output_between_two_lock_holds() {
    let cols = 400;
    let budget = conversation_lock_row_budget(cols);
    let (mut screen, _) = held_after(Screen::new(10, cols, 5_000), 901);
    let first = copy_slice(&screen.term.lock(), NEWEST, 800).expect("newest rows");
    let place = first.last;
    assert!(!first.reached_top);
    let first = first.rows.into_rows_chronological();
    assert_eq!(first.len(), budget);

    screen.write(&rows("second", 0..31));
    let next = copy_slice(&screen.term.lock(), place, 7).expect("the same row");
    let next = next.rows.into_rows_chronological();
    assert_eq!(next.len(), 7);
    assert!(next.iter().any(|row| row.text.starts_with("first")));
    assert!(next[6].has_content_of(&first[0]) && !next[5].has_content_of(&first[0]));

    let top = Place { distance: 880, ..place };
    assert!(
        copy_slice(&screen.term.lock(), top, 7).is_none(),
        "the row is not above this place"
    );
    screen.write(&rows("second", 0..2 * budget));
    assert!(
        copy_slice(&screen.term.lock(), place, 7).is_none(),
        "the row is too far away"
    );
}
