//! Activity rows of Claude Code: one row that counts the calls of a tool group
//! (`Read 1 file, ran 2 shell commands`).
//!
//! Claude Code writes `(ctrl+o to expand)` at the end of the row in some
//! sessions and omits it in others. The paint is the same: the row is muted and
//! its numbers are bold. This pass writes the omitted key hint into the plain
//! text, thus each later rule sees one form of the row.

use super::history::{all_visible_runs_match, is_muted_fg};
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

const EXPAND_HINT: &str = "(ctrl+o to expand)";

/// A long activity row wraps on a narrow panel. More rows than this are other text.
const MAX_ROWS: usize = 4;

/// Give each activity row its key hint, and join the rows of a wrapped one.
pub(super) fn restore_expand_hints(plain_slice: &mut [String], terminal_slice: &[TerminalLine]) {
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
/// muted text that is not italic, then optionally the count of failed calls.
#[must_use]
pub(super) fn has_activity_paint(line: &TerminalLine) -> bool {
    let Some(start) = text_start(&line.text) else {
        return false;
    };
    let text = line.text.trim_end();
    let is_muted = |from: usize, to: usize| {
        all_visible_runs_match(line, from, to, |run| {
            is_muted_fg(run.fg, run.attributes)
                && run.bg == TerminalColor::DefaultBackground
                && !run.attributes.contains(CellAttributes::ITALIC)
        })
    };
    if is_muted(start, text.len()) {
        return true;
    }
    let Some((failed, failed_end)) = failed_count(text) else {
        return false;
    };
    is_muted(start, failed) && (failed_end == text.len() || is_muted(failed_end, text.len()))
}

fn activity_row(plain: &[String], lines: &[TerminalLine]) -> Option<(String, usize)> {
    let first = plain.first()?;
    let start = text_start(first)?;
    if !starts_with_verb(&first[start..]) {
        return None;
    }
    if !has_activity_paint(lines.first()?) {
        return None;
    }
    let mut text = first.clone();
    let mut rows = 1;
    for (row, line) in plain.iter().zip(lines).skip(1) {
        if text.ends_with(EXPAND_HINT) || !continues_count(row) || !has_activity_paint(line) {
            break;
        }
        text.push(' ');
        text.push_str(trim_spaces(row));
        rows += 1;
    }
    if rows > MAX_ROWS {
        return None;
    }
    if !text.ends_with(EXPAND_HINT) {
        let counts = lines[..rows].iter().any(has_bold_number);
        if !counts && !matches!(text[start..].split(' ').next(), Some("Called" | "Calling")) {
            return None;
        }
        text.push(' ');
        text.push_str(EXPAND_HINT);
    }
    collapsed_tool(&text[start..]).map(|_| (text, rows))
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

/// The byte range of `<number> failed` after a `·` separator.
fn failed_count(text: &str) -> Option<(usize, usize)> {
    let (before, after) = text.rsplit_once(" · ")?;
    let start = before.len() + " · ".len();
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let rest = after[digits..].strip_prefix(" failed")?;
    (digits > 0 && (rest.is_empty() || rest.starts_with(' '))).then(|| (start, start + digits + " failed".len()))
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
