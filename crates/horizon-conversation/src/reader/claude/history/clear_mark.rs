//! The marked row that proves a clear, and the copy of the screen above it.
//!
//! Claude Code leaves no row that proves a clear, and a `❯ /clear` row can wait
//! in its queue while nothing is cleared. Horizon thus writes one marked row
//! itself when Claude Code starts the new session
//! ([`TerminalLine::is_clear_mark`]). Text alone is never a clear.
//!
//! Directly above the mark stands a copy of the screen of that moment. Its last
//! rows are controls and not conversation: the command row, a queued prompt
//! that the new session sends, the live status with its tip, the input field
//! and the footer. [`take_clears`] removes them, so that the last answer is the
//! last thing above the line.

use std::ops::Range;

use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::{is_drawn_rule, is_hint_line};
use crate::reader::input::{TerminalColor, TerminalLine};
use crate::reader::live_status::{parse_claude_completed_status, parse_claude_live_status};

use super::super::input_box::MAX_INPUT_BOX_SCAN_LINES;
use super::{all_visible_runs_match, run_at_byte};

/// Rows that a draft, the field borders and a wrapped footer can fill.
const MAX_COPIED_FIELD_ROWS: usize = MAX_INPUT_BOX_SCAN_LINES + 24;
/// Rows that the live status and its lines can fill.
const MAX_COPIED_STATUS_ROWS: usize = 64;
/// The rows below the field hold no more than this, also when they wrap.
const MAX_COPIED_FOOTER_ROWS: usize = 24;

/// The rest of a wrapped tip or footer holds no more rows than this.
const MAX_REST_ROWS: usize = 4;

const QUEUE_HOOK: &str = "  ⎿  Queued · ";
const TIP_HOOK: &str = "  ⎿  Tip: ";
/// `/new` and `/reset` are other names of `/clear`.
const CLEAR_COMMANDS: [&str; 3] = ["/clear", "/new", "/reset"];

/// The rows that prove a clear, in row order.
///
/// This is the only place that decides that a row is a clear. The rows of the
/// copied screen above each mark become blank. The mark keeps its text: it
/// ends every rule that reads upward from the tail.
pub(crate) fn take_clears(plain: &mut [String], terminal: &[TerminalLine]) -> Vec<usize> {
    let clears: Vec<usize> = terminal
        .iter()
        .take(plain.len())
        .enumerate()
        .filter_map(|(idx, row)| row.is_clear_mark().then_some(idx))
        .collect();
    let mut start = 0;
    for &clear in &clears {
        let end = conversation_end(plain, terminal, start..clear);
        for row in &mut plain[end..clear] {
            row.clear();
        }
        start = clear + 1;
    }
    clears
}

/// The first row at or below `floor` that the newest mark in `floor..end` does
/// not cut off.
pub(crate) fn floor_below_clear(terminal: &[TerminalLine], floor: usize, end: usize) -> usize {
    let end = end.min(terminal.len());
    (floor..end)
        .rev()
        .find(|&idx| terminal[idx].is_clear_mark())
        .map_or(floor, |mark| mark + 1)
}

/// Whether `plain` is the prompt row of a command that clears, with or without
/// a name for the new session.
pub(super) fn is_clear_command(plain: &str) -> bool {
    plain
        .strip_prefix("❯ ")
        .or_else(|| plain.strip_prefix("❯\u{00A0}"))
        .and_then(|text| text.split_whitespace().next())
        .is_some_and(|word| CLEAR_COMMANDS.contains(&word))
}

/// The end of the conversation in the part above a mark.
fn conversation_end(plain: &[String], terminal: &[TerminalLine], part: Range<usize>) -> usize {
    let start = part.start;
    let mut end = text_end(plain, &part);
    if let Some(field) = field_start(plain, terminal, start..end) {
        end = text_end(plain, &(start..field));
    }
    if start == 0 && is_rest_of_controls(&plain[..end]) {
        return start;
    }
    end = text_end(plain, &(start..status_start(plain, start..end).unwrap_or(end)));
    end = text_end(plain, &(start..queue_start(plain, terminal, start..end).unwrap_or(end)));
    while let Some(command) = command_start(plain, terminal, start..end) {
        end = text_end(plain, &(start..command));
    }
    end
}

fn text_end(plain: &[String], part: &Range<usize>) -> usize {
    plain[part.clone()]
        .iter()
        .rposition(|row| !row.is_empty())
        .map_or(part.start, |idx| part.start + idx + 1)
}

fn is_banded(line: &TerminalLine) -> bool {
    full_row_band_bg(line).is_some()
        || run_at_byte(line, 0).is_some_and(|run| run.bg != TerminalColor::DefaultBackground)
}

/// A border of the copied field. A terminal that got narrower by a few columns
/// leaves a border that is too short to be a rule in other places.
fn is_field_border(row: &str) -> bool {
    is_drawn_rule(row) || (!row.is_empty() && row.chars().all(|c| c == '─'))
}

/// The copied input field. After a change of the width, each border can stand
/// twice and the footer can wrap to the first column.
fn field_start(plain: &[String], terminal: &[TerminalLine], part: Range<usize>) -> Option<usize> {
    let floor = part.start.max(part.end.saturating_sub(MAX_COPIED_FIELD_ROWS));
    let mut lowest_border = None;
    for idx in (floor..part.end).rev() {
        let row = &plain[idx];
        if row.starts_with(['●', '⏺']) && !is_effort_row(row) || parse_claude_completed_status(row).is_some() {
            return None;
        }
        if is_field_border(row) {
            lowest_border = lowest_border.or(Some(idx));
            continue;
        }
        if !row.starts_with('❯') {
            continue;
        }
        if is_banded(&terminal[idx]) {
            return None;
        }
        if idx == floor {
            break;
        }
        if !is_field_border(&plain[idx - 1]) {
            return None;
        }
        let border = plain[floor..idx].iter().rposition(|row| !is_field_border(row));
        return Some(border.map_or(floor, |above| floor + above + 1));
    }
    // The window can start inside the copied field. All rows above the lower
    // border are then a part of the draft.
    let cut = part.start == 0 && floor == 0;
    lowest_border
        .filter(|border| cut && part.end - border <= MAX_COPIED_FOOTER_ROWS && !plain[*border].starts_with(' '))
        .map(|_| 0)
}

/// `● high · /effort` stands at the first column when the footer wraps.
fn is_effort_row(row: &str) -> bool {
    row.ends_with(" · /effort")
}

/// The live status with its tip or its tasks. A narrow terminal can wrap these
/// rows to the first column and leave a blank row between them.
fn status_start(plain: &[String], part: Range<usize>) -> Option<usize> {
    let floor = part.start.max(part.end.saturating_sub(MAX_COPIED_STATUS_ROWS));
    let mut tip = None;
    for idx in (floor..part.end).rev() {
        let row = &plain[idx];
        if parse_claude_live_status(row).is_some() {
            return Some(idx);
        }
        if row.starts_with(['●', '⏺', '❯']) || parse_claude_completed_status(row).is_some() {
            return None;
        }
        if row.starts_with(TIP_HOOK) {
            tip = Some(idx);
        }
    }
    // The window can start below the status row.
    tip.filter(|&tip| tip == 0)
}

/// The window can start inside the tip above the field or inside the footer
/// below it. No row of a conversation ends at the first column without a marker,
/// and text of an answer starts at the third column.
fn is_rest_of_controls(rows: &[String]) -> bool {
    let is_wrapped = |row: &str| !row.starts_with(' ');
    let ends_wrapped = rows.last().is_some_and(|row| is_wrapped(row));
    let mut count = 0;
    rows.iter().filter(|row| !row.is_empty()).all(|row| {
        count += 1;
        let is_marker = row.starts_with(['●', '⏺', '❯']) && !is_effort_row(row)
            || parse_claude_completed_status(row).is_some()
            || parse_claude_live_status(row).is_some();
        count <= MAX_REST_ROWS
            && !is_marker
            && (ends_wrapped || is_wrapped(row) || row.starts_with("     ") || is_hint_line(row, false))
    })
}

/// The prompts that wait in the queue of the old session. The new session
/// sends them again, thus they are no messages of the old one.
fn queue_start(plain: &[String], terminal: &[TerminalLine], part: Range<usize>) -> Option<usize> {
    let hook = part.end.checked_sub(1).filter(|&idx| idx >= part.start)?;
    if !plain[hook].starts_with(QUEUE_HOOK) {
        return None;
    }
    let mut first = hook;
    let mut at = hook;
    while at > part.start {
        at -= 1;
        let (row, line) = (&plain[at], &terminal[at]);
        if row.starts_with("❯ ") {
            // A sent prompt has another color than its marker. Without colors
            // only the row above the hook is sure to wait.
            let waits = if line.has_ansi() {
                is_banded(line) && has_one_color(line, row.len())
            } else {
                first == hook
            };
            if !waits {
                break;
            }
            first = at;
            if at == part.start || !plain[at - 1].is_empty() {
                break;
            }
            at -= 1;
        } else if !row.starts_with("  ") || !is_banded(line) {
            break;
        }
    }
    Some(first)
}

fn has_one_color(line: &TerminalLine, end: usize) -> bool {
    run_at_byte(line, 0).is_some_and(|marker| all_visible_runs_match(line, 0, end, |run| run.fg == marker.fg))
}

/// The row of the command that clears, with the wrapped rows of its name.
fn command_start(plain: &[String], terminal: &[TerminalLine], part: Range<usize>) -> Option<usize> {
    let last = part.end.checked_sub(1).filter(|&idx| idx >= part.start)?;
    let first = (part.start..=last)
        .rev()
        .find(|&idx| !(plain[idx].starts_with("  ") && is_banded(&terminal[idx])))?;
    is_clear_command(&plain[first]).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows that stay above the mark. `rows` ends directly above it.
    fn kept(rows: &[&str]) -> usize {
        let mut terminal: Vec<TerminalLine> = rows.iter().map(|row| TerminalLine::from_raw(row)).collect();
        let mut mark = TerminalLine::from_raw("Conversation cleared");
        mark.mark_clear();
        terminal.push(mark);
        let mut plain: Vec<String> = terminal.iter().map(|row| row.text.trim_end().to_owned()).collect();
        assert_eq!(take_clears(&mut plain, &terminal), [rows.len()]);
        assert_eq!(plain[rows.len()], "Conversation cleared");
        text_end(&plain, &(0..rows.len()))
    }

    const BAND: &str = "\x1b[48;2;50;50;50m\x1b[38;2;168;168;168m";
    const RULE: &str = "────────────────────";

    #[test]
    fn a_long_draft_and_its_footer_go() {
        let mut rows = vec!["❯ Name the tide", "", "● High tide.", "", RULE, "❯\u{a0}one"];
        rows.extend(["  more"; 40]);
        rows.extend([RULE, "  ⏵⏵ auto mode on", "● high · /effort"]);
        assert_eq!(kept(&rows), 3);
    }

    #[test]
    fn a_rule_in_an_answer_is_no_field() {
        for tail in [
            vec!["● High tide.", "", RULE, "  after the rule"],
            vec!["● High tide.", "  ❯ /clear"],
            vec!["● High tide.", "  ⎿  Queued"],
            vec!["● High tide.", "", "✻ Worked for 3s"],
        ] {
            let rows = [vec!["❯ Name the tide", ""], tail].concat();
            assert_eq!(kept(&rows), rows.len(), "{rows:?}");
        }
    }

    #[test]
    fn a_sent_prompt_above_a_queued_prompt_stays() {
        let sent = format!("{BAND}❯ \x1b[38;2;255;255;255mName the tide\x1b[0m");
        let queued = format!("{BAND}❯ Name the wind\x1b[0m");
        let rest = format!("{BAND}  and the wave\x1b[0m");
        let hook = "  ⎿  Queued · ctrl+enter to send now";
        assert_eq!(kept(&[&sent, "", &queued, "", &queued, &rest, hook]), 1);
    }

    #[test]
    fn a_window_that_starts_in_the_copied_screen_keeps_nothing_of_it() {
        for cut in [
            vec!["  more of the draft", RULE, "  ⏵⏵ auto mode on"],
            vec!["  ⎿  Tip: Use plan mode", "", RULE, "❯\u{a0}", RULE],
            vec![RULE, "❯\u{a0}", RULE],
            vec!["❯\u{a0}one", RULE, "  ⏵⏵ auto mode on"],
        ] {
            assert_eq!(kept(&cut), 0, "{cut:?}");
        }
        // The end of an answer has no border of the field below it.
        assert_eq!(kept(&["  the last words."]), 1);
        assert_eq!(
            kept(&["  the last words.", "", "✽ Musing… (running SessionEnd hook · 1s)"]),
            1
        );
    }
}
