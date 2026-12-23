//! The transcript rows that a tall Agy form covers (CONV-190).
//!
//! Agy draws a form in the place of its composer and does not scroll the
//! terminal for it. It writes the last part of its screen from the first screen
//! row, so the rows above that part are in no terminal row until the form
//! closes. This module remembers them.

use super::agy_activity::AgyLiveTail;
use super::ends_with_line_format_completed_marker;
use crate::model::AgentKind;
use crate::reader::agent_common::{drop_agent_tail, has_live_agy_composer};
use crate::reader::common::trim_right;
use crate::reader::input::TerminalLine;
use crate::reader::permission::{is_full_rule, open_agy_form};

/// Equal rows that prove that a taller composer covers rows.
const COMPOSER_PROOF_ROWS: usize = 3;

/// The transcript rows of one Agy screen, also while a form covers them.
#[derive(Default)]
pub struct AgyCoveredRows {
    known: Vec<TerminalLine>,
    plain: Vec<String>,
    /// Columns of the terminal, from the rule of the composer.
    width: usize,
}

/// What a screen shows below its transcript rows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Below {
    Form,
    Composer,
}

struct Screen {
    below: Below,
    transcript_end: usize,
    width: usize,
}

impl AgyCoveredRows {
    /// The rows that belong between the scrollback and `screen`. `scrolled` are
    /// the lines that entered the scrollback after the last call.
    #[must_use]
    pub fn read(&mut self, scrolled: &[TerminalLine], screen: &[TerminalLine]) -> Vec<TerminalLine> {
        self.drop_scrolled(scrolled);
        let mut plain: Vec<String> = screen.iter().map(|line| trim_right(&line.text)).collect();
        let Some(Screen {
            below,
            transcript_end,
            width,
        }) = Screen::read(screen, &plain)
        else {
            return Vec::new();
        };
        if width != self.width {
            self.forget();
        }
        plain.truncate(transcript_end);
        let covered = covered_count(&self.plain, &plain, below);
        let rows = self.known[..covered].to_vec();
        if below == Below::Composer {
            self.known.truncate(covered);
            self.known.extend_from_slice(&screen[..transcript_end]);
            self.plain.truncate(covered);
            self.plain.append(&mut plain);
            self.width = width;
        }
        rows
    }

    /// The next screen is not a continuation of the last one.
    pub fn forget(&mut self) {
        self.known.clear();
        self.plain.clear();
    }

    fn drop_scrolled(&mut self, scrolled: &[TerminalLine]) {
        let count = scrolled.len().min(self.plain.len());
        let is_top = scrolled[..count]
            .iter()
            .zip(&self.plain)
            .enumerate()
            .all(|(idx, (line, known))| is_same_row(known, &trim_right(&line.text), idx + 1 == self.plain.len()));
        if is_top {
            self.known.drain(..count);
            self.plain.drain(..count);
        } else {
            self.forget();
        }
    }
}

impl Screen {
    fn read(screen: &[TerminalLine], plain: &[String]) -> Option<Self> {
        let is_rule = |row: &&String| is_full_rule(row);
        let (below, end, rule) = if let Some(form) = open_agy_form(screen, plain) {
            (Below::Form, form.start, plain[form.start..].iter().find(is_rule)?)
        } else if has_live_agy_composer(screen, plain) {
            let end = drop_agent_tail(screen, plain, AgentKind::Agy);
            let completed = ends_with_line_format_completed_marker(AgentKind::Agy, screen, plain, end);
            let live = AgyLiveTail::read(AgentKind::Agy, screen, plain, end, completed);
            let rule = plain.iter().rfind(is_rule)?;
            (Below::Composer, live.map_or(end, |tail| tail.start), rule)
        } else {
            return None;
        };
        Some(Self {
            below,
            transcript_end: plain[..end]
                .iter()
                .rposition(|row| !row.is_empty())
                .map_or(0, |row| row + 1),
            width: rule.chars().count(),
        })
    }
}

/// How many of the `known` rows stand above the first row of `now`.
fn covered_count(known: &[String], now: &[String], below: Below) -> usize {
    match below {
        Below::Form => last_rows_place(known, now).unwrap_or_else(|| best_place(known, now)),
        Below::Composer => top_place(known, now),
    }
}

/// The place where each last known row is in `now`.
fn last_rows_place(known: &[String], now: &[String]) -> Option<usize> {
    (known.len().saturating_sub(now.len())..known.len()).find(|&covered| {
        let overlap = &known[covered..];
        same_rows(overlap, now).count() == overlap.len()
    })
}

/// Rows can change near the composer, so the first rows of the screen prove the
/// place.
fn top_place(known: &[String], now: &[String]) -> usize {
    let mut best = (COMPOSER_PROOF_ROWS - 1, 0);
    for covered in 0..known.len() {
        let equal = same_rows(&known[covered..], now).filter(|(old, new)| !old.is_empty() && old == new);
        best = better(best, (equal.count(), covered));
    }
    best.1
}

/// The rows of `old` and `new` up to the first row that is not the same.
fn same_rows<'a>(old: &'a [String], new: &'a [String]) -> impl Iterator<Item = (&'a String, &'a String)> {
    let pairs = old.iter().zip(new).enumerate();
    let same = pairs.take_while(|(idx, (known, now))| is_same_row(known, now, idx + 1 == old.len()));
    same.map(|(_, pair)| pair)
}

/// A form can also take the place of the last known rows, and a row can change
/// together with it. The place with the most equal rows is correct.
fn best_place(known: &[String], now: &[String]) -> usize {
    let mut best = (0, known.len());
    for first in 0..now.len() {
        // The known rows start at row `first` of the screen: nothing is covered.
        best = better(best, (score(known, &now[first..]), 0));
    }
    for covered in 1..known.len() {
        best = better(best, (score(&known[covered..], now), covered));
    }
    best.1
}

fn better(best: (usize, usize), other: (usize, usize)) -> (usize, usize) {
    if other.0 > best.0 { other } else { best }
}

/// An equal row counts more than a row that changed. A complete tool row with
/// text below it does not change, so a similar row is another tool.
fn score(old: &[String], new: &[String]) -> usize {
    let text_end = old
        .iter()
        .rposition(|row| !row.is_empty() && tool_name(row).is_none())
        .unwrap_or(0);
    let rows = old.iter().zip(new).enumerate().filter(|(_, (old, _))| !old.is_empty());
    rows.map(|(idx, (known, now))| {
        if known == now {
            2
        } else if idx < text_end && !is_running_tool(known) {
            0
        } else {
            usize::from(is_same_row(known, now, idx + 1 == old.len()))
        }
    })
    .sum()
}

/// A tool row changes its verb and its count when the tool ends, and the last
/// row of a reply can still grow.
fn is_same_row(old: &str, new: &str, is_last: bool) -> bool {
    old == new
        || (is_last && !old.is_empty() && new.starts_with(old))
        || tool_letter(old).is_some_and(|letter| tool_letter(new) == Some(letter))
}

/// `R` for `○ Running …` and for `● Ran …`.
fn tool_letter(row: &str) -> Option<char> {
    tool_name(row)?.chars().next()
}

fn is_running_tool(row: &str) -> bool {
    tool_name(row).is_some_and(|name| name.ends_with("ing"))
}

/// The first word of a tool row, for example `Running`.
fn tool_name(row: &str) -> Option<&str> {
    row.strip_prefix(['●', '○', '⏺'])?.strip_prefix(' ')?.split(' ').next()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = "────────────────────────────────────────";

    fn lines(rows: &[&str]) -> Vec<TerminalLine> {
        rows.iter().map(|row| TerminalLine::from_raw(row)).collect()
    }

    fn composer(rows: &[&str]) -> Vec<TerminalLine> {
        lines(&[rows, &["", RULE, ">", RULE, "? for shortcuts"]].concat())
    }

    fn form(rows: &[&str]) -> Vec<TerminalLine> {
        let card = [
            "\x1b[1mCommand\x1b[0m",
            RULE,
            "",
            "read-log --all",
            "",
            "Do you want to proceed?",
            "> 1. Yes",
            "  2. No",
            "",
            "  ↑/↓ Navigate · ctrl+r Review",
            "esc to cancel",
        ];
        lines(&[rows, &card].concat())
    }

    /// Rows that `next` covers after `first`.
    fn covered(first: &[TerminalLine], next: &[TerminalLine]) -> Vec<String> {
        let mut state = AgyCoveredRows::default();
        assert!(state.read(&[], first).is_empty());
        texts(&state.read(&[], next))
    }

    fn texts(rows: &[TerminalLine]) -> Vec<String> {
        rows.iter().map(|row| row.text.clone()).collect()
    }

    const REPLY: [&str; 6] = [
        "  The tide is low.",
        "",
        "  - Pier one is dry.",
        "  - Pier two is dry.",
        "",
        "● Running (read-log)",
    ];

    #[test]
    fn a_form_covers_the_rows_that_it_does_not_show() {
        assert_eq!(covered(&composer(&REPLY), &form(&REPLY[3..])), REPLY[..3]);
        assert_eq!(covered(&composer(&REPLY), &form(&REPLY)), [""; 0]);
    }

    #[test]
    fn a_form_that_fills_the_screen_covers_every_row() {
        assert_eq!(covered(&composer(&REPLY), &form(&[])), REPLY);
    }

    #[test]
    fn a_tool_row_that_changes_is_the_same_row() {
        assert_eq!(covered(&composer(&REPLY), &form(&["● Ran 1 command", ""])), REPLY[..5]);
        assert_eq!(covered(&composer(&REPLY), &form(&["○ Thought for 2s", ""])), REPLY);
    }

    #[test]
    fn a_form_in_the_place_of_the_last_rows_covers_nothing_twice() {
        let mut now = REPLY[..4].to_vec();
        now[0] = "  The tide is high.";
        assert_eq!(covered(&composer(&REPLY), &form(&now)), [""; 0]);
        let shifted = [&["  A notice of one row."], &REPLY[..4]].concat();
        assert_eq!(covered(&composer(&REPLY), &form(&shifted)), [""; 0]);
    }

    #[test]
    fn an_equal_row_higher_up_is_not_the_place_of_the_last_row() {
        let rows = [
            "● Edited 1 file (pier.txt)",
            "",
            "  The file is ready.",
            "",
            "○ Editing 1 file (pier.txt)",
        ];
        assert_eq!(covered(&composer(&rows), &form(&[rows[0], ""])), rows[..4]);
    }

    #[test]
    fn a_new_tool_is_not_an_older_complete_tool() {
        let rows = [
            "● Edited 1 file (pier.txt)",
            "",
            "  The file is ready.",
            "",
            "> Now edit the tide table.",
            "",
            "  I start with the table.",
        ];
        assert_eq!(
            covered(&composer(&rows), &form(&["● Edited 1 file (tide.txt)", ""])),
            rows
        );
    }

    #[test]
    fn a_reply_that_grows_before_the_form_opens_keeps_its_place() {
        let first = composer(&REPLY[..3]);
        let next = form(&["  - Pier one is dry. The next", "  check is at noon.", ""]);
        assert_eq!(covered(&first, &next), REPLY[..2]);
    }

    #[test]
    fn the_rows_come_back_one_time_when_the_form_closes() {
        let mut state = AgyCoveredRows::default();
        let _ = state.read(&[], &composer(&REPLY));
        assert_eq!(state.read(&[], &form(&REPLY[4..])).len(), 4);
        assert_eq!(state.read(&[], &form(&REPLY[4..])).len(), 4);
        assert!(state.read(&[], &composer(&REPLY)).is_empty());
    }

    #[test]
    fn rows_in_the_scrollback_are_not_covered() {
        let mut state = AgyCoveredRows::default();
        let _ = state.read(&[], &composer(&REPLY));
        let rows = state.read(&lines(&REPLY[..2]), &form(&REPLY[4..]));
        assert_eq!(texts(&rows), REPLY[2..4]);
    }

    #[test]
    fn other_rows_in_the_scrollback_end_the_memory() {
        let mut state = AgyCoveredRows::default();
        let _ = state.read(&[], &composer(&REPLY));
        assert!(state.read(&lines(&["  Another text."]), &form(&REPLY[4..])).is_empty());
    }

    #[test]
    fn another_width_ends_the_memory() {
        let mut wide = form(&REPLY[4..]);
        wide[3] = TerminalLine::from_raw(&RULE.repeat(2));
        assert!(covered(&composer(&REPLY), &wide).is_empty());
    }

    #[test]
    fn a_taller_composer_covers_rows_only_with_proof() {
        let first = composer(&REPLY);
        assert_eq!(covered(&first, &composer(&REPLY[2..])), REPLY[..2]);
        assert!(covered(&first, &composer(&REPLY[4..])).is_empty());
        assert!(covered(&first, &composer(&["  A new text."])).is_empty());
    }

    #[test]
    fn the_first_rows_of_a_taller_composer_are_the_proof() {
        let rows = [&REPLY[..], &["", "", "  The log is short."]].concat();
        let one_blank_row = [&REPLY[2..], &["", "  The log is short."]].concat();
        assert_eq!(covered(&composer(&rows), &composer(&one_blank_row)), REPLY[..2]);
        let new_top = [&["  A new text."], &REPLY[2..]].concat();
        assert!(covered(&composer(&rows), &composer(&new_top)).is_empty());
    }

    #[test]
    fn rows_stay_known_while_the_composer_is_taller() {
        let mut state = AgyCoveredRows::default();
        let _ = state.read(&[], &composer(&REPLY));
        for _ in 0..2 {
            assert_eq!(state.read(&[], &composer(&REPLY[2..])).len(), 2);
        }
        assert!(state.read(&[], &composer(&REPLY)).is_empty());
    }

    #[test]
    fn a_screen_without_composer_and_form_covers_nothing() {
        assert!(covered(&composer(&REPLY), &lines(&["$ ls", "pier"])).is_empty());
    }
}
