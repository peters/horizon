//! Activity rows of Claude Code: one row that counts the calls of a tool group
//! (`Read 1 file, ran 2 shell commands`).
//!
//! Claude Code writes `(ctrl+o to expand)` at the end of the row in some
//! sessions and omits it in others. The paint is the same: the row is muted and
//! its numbers are bold. This pass writes the omitted key hint into the plain
//! text, thus each later rule sees one form of the row.
//!
//! When the program thinks and calls tools in one group, it puts the thinking at
//! the start of the row (`Thought for 5s, read 1 file`). This pass removes that
//! start, thus the row is the tool row of its calls. While the group works, the
//! text has the color of a reply, and only the marker and the key hint are muted.
//!
//! A row with a thinking and no call (`Thought for 5s`) is in no block, so this
//! pass makes it an empty row.

use super::history::{all_visible_runs_match, is_muted_fg, run_at_byte};
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;
use crate::reader::timing::is_duration_token;

const EXPAND_HINT: &str = "(ctrl+o to expand)";

/// A long activity row wraps on a narrow panel. More rows than this are other text.
const MAX_ROWS: usize = 4;

const THINKING_STARTS: [&str; 2] = ["Thought for ", "Thinking for "];

/// Give each activity row its key hint, join the rows of a wrapped one, and
/// remove a row that has only a thinking.
pub(in crate::reader) fn restore_expand_hints(plain_slice: &mut [String], terminal_slice: &[TerminalLine]) {
    let mut idx = 0;
    while idx < plain_slice.len() {
        let after_gap = idx == 0 || plain_slice[idx - 1].is_empty();
        let found = after_gap
            .then(|| activity_row(&plain_slice[idx..], &terminal_slice[idx..]))
            .flatten();
        let Some((text, rows)) = found else {
            idx += 1;
            continue;
        };
        plain_slice[idx] = text;
        plain_slice[idx + 1..idx + rows].iter_mut().for_each(String::clear);
        idx += rows;
    }
}

/// Return `true` when the paint of the row is the paint of an activity row:
/// muted text that is not italic, with its numbers and the count of failed calls.
#[must_use]
pub(super) fn has_activity_paint(line: &TerminalLine) -> bool {
    text_start(&line.text).is_some_and(|start| {
        all_visible_runs_match(line, start, line.text.len(), |run| {
            run.bg == TerminalColor::DefaultBackground
                && !run.attributes.contains(CellAttributes::ITALIC)
                && (is_muted_fg(run.fg, run.attributes) || is_count(line, run))
        })
    })
}

fn activity_row(plain: &[String], lines: &[TerminalLine]) -> Option<(String, usize)> {
    let first = plain.first()?;
    let start = text_start(first)?;
    let thinks = THINKING_STARTS.iter().any(|words| first[start..].starts_with(words));
    if !thinks && !starts_with_verb(&first[start..]) {
        return None;
    }
    let works = thinks && has_muted_marker(lines.first()?);
    let has_paint = |line: &TerminalLine| works || has_activity_paint(line);
    if !has_paint(lines.first()?) {
        return None;
    }
    // The name of a server can start a wrapped row with a capital letter. The key
    // hint proves the end of such a row.
    let hinted = thinks
        .then(|| join_rows(plain, lines, |row, line| text_start(row) == Some(2) && has_paint(line)))
        .filter(|(text, _)| text.ends_with(EXPAND_HINT));
    let (mut text, rows) =
        hinted.unwrap_or_else(|| join_rows(plain, lines, |row, line| continues_count(row) && has_paint(line)));
    if rows > MAX_ROWS {
        return None;
    }
    if thinks && is_thinking_alone(&text[start..]) {
        return Some((String::new(), rows));
    }
    if !text.ends_with(EXPAND_HINT) {
        let counts = lines[..rows].iter().any(has_bold_number);
        if !counts && !matches!(text[start..].split(' ').next(), Some("Called" | "Calling")) {
            return None;
        }
        text.push(' ');
        text.push_str(EXPAND_HINT);
    }
    if thinks {
        text = format!("{}{}", &text[..start], without_thinking(&text[start..])?);
    }
    collapsed_tool(&text[start..]).map(|_| (text, rows))
}

/// Join the first row and each row below that `continues` it, up to the key hint.
fn join_rows(
    plain: &[String],
    lines: &[TerminalLine],
    continues: impl Fn(&str, &TerminalLine) -> bool,
) -> (String, usize) {
    let mut text = plain[0].clone();
    let mut rows = 1;
    for (row, line) in plain.iter().zip(lines).skip(1) {
        if text.ends_with(EXPAND_HINT) || !continues(row, line) {
            break;
        }
        text.push(' ');
        text.push_str(trim_spaces(row));
        rows += 1;
    }
    (text, rows)
}

fn after_thinking_start(text: &str) -> Option<&str> {
    THINKING_STARTS.iter().find_map(|words| text.strip_prefix(words))
}

/// `Thought for 5s (ctrl+o to expand)`, or `Thinking for 5s… (ctrl+o to expand)`.
/// The key hint is necessary, because the row has no call that proves it.
fn is_thinking_alone(text: &str) -> bool {
    after_thinking_start(text)
        .and_then(|timed| timed.strip_suffix(EXPAND_HINT))
        .is_some_and(|duration| is_duration_token(duration.trim_end().trim_end_matches('…')))
}

/// `Thought for 5s, read 1 file` without its thinking is `Read 1 file`.
fn without_thinking(text: &str) -> Option<String> {
    let (duration, calls) = after_thinking_start(text)?.split_once(", ")?;
    let first = calls.chars().next().filter(|_| is_duration_token(duration))?;
    Some(format!("{}{}", first.to_ascii_uppercase(), &calls[first.len_utf8()..]))
}

/// The marker of a group that works is muted in the two frames of its blinking:
/// the glyph, or a painted space. The marker of a reply is not muted.
fn has_muted_marker(line: &TerminalLine) -> bool {
    run_at_byte(line, 0)
        .is_some_and(|run| run.bg == TerminalColor::DefaultBackground && is_muted_fg(run.fg, run.attributes))
}

fn starts_with_verb(text: &str) -> bool {
    text.split_once(' ')
        .is_some_and(|(verb, _)| collapsed_tool(&format!("{verb} {EXPAND_HINT}")).is_some())
}

/// The first word of a wrapped row is in the middle of the sentence, thus it has
/// no capital letter. Another program row directly below starts with one.
fn continues_count(row: &str) -> bool {
    row.strip_prefix("  ").is_some_and(|rest| {
        rest.starts_with(|first: char| {
            first.is_ascii_lowercase() || first.is_ascii_digit() || matches!(first, '(' | '·')
        })
    })
}

/// The text starts after two spaces, or after the marker of a group that works.
fn text_start(row: &str) -> Option<usize> {
    let start = ["  ", "● ", "⏺ "]
        .iter()
        .find(|prefix| row.starts_with(**prefix))?
        .len();
    row[start..]
        .chars()
        .next()
        .is_some_and(|first| first != ' ' && first != '⎿')
        .then_some(start)
}

/// Return `true` for a bold number or duration, and for `<number> failed` after a
/// `·`. The ANSI themes do not mute a bold number. A narrow panel can wrap the row
/// between the number and `failed`.
fn is_count(line: &TerminalLine, run: &StyleRun) -> bool {
    let (Some(before), Some(words)) = (line.text.get(..run.start), line.text.get(run.start..run.end)) else {
        return false;
    };
    let before = before.trim_end();
    let words = words.trim();
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let after_failed_dot = before.is_empty() || before.ends_with('·');
    (run.attributes.contains(CellAttributes::BOLD) && (is_number(words) || is_duration_token(words)))
        || (after_failed_dot && is_number(words.strip_suffix(" failed").unwrap_or(words)))
        || (before.is_empty() && words == "failed")
}

fn has_bold_number(line: &TerminalLine) -> bool {
    line.runs.iter().any(|run| {
        run.attributes.contains(CellAttributes::BOLD)
            && line
                .text
                .get(run.start..run.end)
                .is_some_and(|text| text.contains(|ch: char| ch.is_ascii_digit()))
    })
}
