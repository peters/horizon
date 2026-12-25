//! A turn that is longer than the reader input keeps all its text when the
//! older pages of the turn are loaded.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use horizon_conversation::BlockBody;

use super::super::{ConversationSource, ConversationWorker, PageRequestStatus};
use super::paging::{extract_full_terminal_lines_oracle, settle, step_update_and_settle};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};
use crate::terminal::Terminal;

const SESSION_ROWS: usize = 4_900;

#[derive(Clone, Copy)]
struct Shape {
    result_rows: usize,
    reply_rows: usize,
    /// Text rows of the thinking below each prompt, result and reply. A blank
    /// row is below each second one, so the count is even.
    thinking_rows: usize,
    calls_per_prompt: Option<usize>,
    /// Pages count back from the live end. More rows after the last call put
    /// the page seams on another row of a call.
    shift: usize,
}

impl Shape {
    const fn call_rows(self) -> usize {
        self.result_rows + self.reply_rows + 3 + 3 * self.thinking_rows
    }
}

/// A thinking of Claude Code in its detailed transcript.
fn thinking(call: usize, place: char, rows: usize) -> impl Iterator<Item = String> {
    (0..rows).flat_map(move |row| {
        let marker = if row == 0 { '∴' } else { ' ' };
        let text = format!("\x1b[38;2;168;168;168m{marker} idea{call:04}{place}{row:03} is a thought.\x1b[0m");
        std::iter::once(text).chain((row % 2 == 1).then(String::new))
    })
}

fn feed_calls(terminal: &Terminal, start: usize, count: usize, shape: Shape) {
    let mut raw = Vec::new();
    for call in start..start + count {
        if shape.calls_per_prompt.map_or(call == 0, |every| call % every == 0) {
            raw.push(format!("❯ Do the long job part{call:04}"));
            raw.push(String::new());
            raw.extend(thinking(call, 'p', shape.thinking_rows));
        }
        raw.push(format!("● Bash(echo station{call:04})"));
        raw.extend((0..shape.result_rows).map(|row| {
            let marker = if row == 0 { '⎿' } else { ' ' };
            format!("  {marker}  level{call:04}r{row:02}")
        }));
        raw.push(String::new());
        raw.extend(thinking(call, 'r', shape.thinking_rows));
        raw.extend((0..shape.reply_rows).map(|row| {
            let marker = if row == 0 { '●' } else { ' ' };
            format!("{marker} Reading rep{call:04}r{row:02} is nominal.")
        }));
        raw.push(String::new());
        raw.extend(thinking(call, 'a', shape.thinking_rows));
    }
    raw.push("● The next part starts.".to_owned());
    raw.extend((0..shape.shift).map(|row| format!("  Row {row}.")));
    raw.push(String::new());
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    if terminal.content_generation() > 0 {
        terminal.feed_test_bytes(b"\r\n");
    }
    feed_lines(terminal, &refs);
}

/// The blocks on screen, by the line that holds a scroll position.
fn shown_blocks(source: &ConversationSource) -> BTreeMap<u64, BlockBody> {
    let view = source.history_view().expect("history view");
    view.document
        .blocks
        .iter()
        .map(|block| (block.id.line(), block.body.clone()))
        .collect()
}

/// A result without its command. Only the page above can hold the command.
fn is_result_without_command(body: &BlockBody) -> bool {
    matches!(body, BlockBody::ToolRun(calls) if calls.first().is_some_and(|call| call.name.is_empty()))
}

/// Loads all pages. A page adds blocks above the loaded ones. It does not
/// change a loaded block, so a scroll position stays on its text. Only the
/// first loaded block can change: a result joins its command.
fn load_all_pages(source: &mut ConversationSource, terminal: &Terminal, worker: &ConversationWorker) {
    while source.has_more_history_above() {
        let before = shown_blocks(source);
        assert_eq!(
            source.request_older_page(terminal, worker),
            PageRequestStatus::Scheduled
        );
        settle(source, worker);
        let after = shown_blocks(source);
        let incomplete = before.values().next().is_some_and(is_result_without_command);
        for (line, body) in before.iter().skip(usize::from(incomplete)) {
            assert_eq!(after.get(line), Some(body), "block at line {line}");
        }
        assert!(
            source
                .loaded_page_ranges()
                .windows(2)
                .all(|pair| pair[0].end_line == pair[1].start_line),
            "no line is between two pages or on two pages"
        );
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
}

/// Rows with a word of their own that the terminal holds and the history view
/// does not, and rows of a thinking that it shows, as `(logical line, row)`.
fn wrong_rows(source: &ConversationSource, terminal: &Terminal) -> Vec<(u64, String)> {
    let ranges = source.loaded_page_ranges();
    let live_end = ranges.last().expect("loaded pages").end_line;
    let oracle = extract_full_terminal_lines_oracle(terminal, live_end);
    let view = source.history_view().expect("history view");
    // Debug text writes a line break as `\n`, which would join the next word.
    let shown = format!("{:?}", view.document.blocks).replace("\\n", " ");
    let shown: HashSet<&str> = words(&shown).collect();
    (oracle.base_line..)
        .zip(&oracle.lines)
        .filter(|(_, line)| {
            let is_thinking = line.text.contains("idea");
            words(&line.text)
                .filter(|word| word.chars().any(|c| c.is_ascii_digit()) && word.len() > 6)
                .any(|word| shown.contains(word) == is_thinking)
        })
        .map(|(line_no, line)| (line_no, line.text.trim().to_owned()))
        .collect()
}

/// Wrong rows after all pages load, and after the live turn then grows.
fn run_session(panel: u64, shape: Shape) -> [Vec<(u64, String)>; 2] {
    let calls = SESSION_ROWS / shape.call_rows();
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(panel), PanelKind::Claude);
    let mut clock = Instant::now();

    feed_calls(&terminal, 0, calls, shape);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    load_all_pages(&mut source, &terminal, &worker);
    let after_load = wrong_rows(&source, &terminal);

    let calls_per_step = 220_usize.div_ceil(shape.call_rows());
    for step in 0..6 {
        feed_calls(&terminal, calls + step * calls_per_step, calls_per_step, shape);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    }
    load_all_pages(&mut source, &terminal, &worker);
    let after_growth = wrong_rows(&source, &terminal);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
    [after_load, after_growth]
}

/// Shifts of `shape` with wrong rows, as `(shift, [after the load, after more
/// output])`.
fn shifts_with_wrong_rows(panel: u64, shape: Shape, shifts: std::ops::Range<usize>) -> Vec<(usize, [usize; 2])> {
    shifts
        .map(|shift| {
            let session = Shape { shift, ..shape };
            (shift, run_session(panel + shift as u64, session).map(|rows| rows.len()))
        })
        .filter(|(_, counts)| *counts != [0, 0])
        .collect()
}

const SHORT_CALLS: Shape = Shape {
    result_rows: 1,
    reply_rows: 3,
    thinking_rows: 0,
    calls_per_prompt: None,
    shift: 0,
};

#[test]
fn pages_of_short_turns_show_every_row() {
    let shape = Shape {
        calls_per_prompt: Some(5),
        ..SHORT_CALLS
    };
    assert_eq!(shifts_with_wrong_rows(23_001, shape, 0..shape.call_rows()), []);
}

#[test]
fn pages_of_one_long_turn_show_every_row() {
    let shape = SHORT_CALLS;
    assert_eq!(shifts_with_wrong_rows(23_101, shape, 0..shape.call_rows()), []);
}

#[test]
fn pages_of_one_long_turn_with_long_replies_show_every_row() {
    let shape = Shape {
        reply_rows: 20,
        ..SHORT_CALLS
    };
    assert_eq!(shifts_with_wrong_rows(23_201, shape, 0..shape.call_rows()), []);
}

#[test]
fn pages_of_one_long_turn_with_long_results_show_every_row() {
    let shape = Shape {
        result_rows: 15,
        ..SHORT_CALLS
    };
    assert_eq!(shifts_with_wrong_rows(23_301, shape, 0..shape.call_rows()), []);
}

#[test]
fn pages_of_one_long_turn_show_no_thinking() {
    let shape = Shape {
        thinking_rows: 4,
        ..SHORT_CALLS
    };
    assert_eq!(shifts_with_wrong_rows(23_401, shape, 0..shape.call_rows()), []);
}

/// Here a seam also cuts a thinking directly below a prompt.
#[test]
fn pages_of_short_turns_show_no_thinking() {
    let shape = Shape {
        thinking_rows: 4,
        calls_per_prompt: Some(3),
        ..SHORT_CALLS
    };
    assert_eq!(shifts_with_wrong_rows(23_501, shape, 0..shape.call_rows()), []);
}
