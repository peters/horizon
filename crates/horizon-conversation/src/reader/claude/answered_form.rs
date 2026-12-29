//! The part of an answered form that stays in the scrollback.
//!
//! Claude Code erases an answered form only on the screen. The rows of a long
//! form that were above the screen stay. Below them, Claude Code draws the end
//! of the conversation again, so some rows above the form occur two times.
//!
//! The reader proves a form by what only the program draws:
//!
//! ```text
//! ────────────────────────────────  a solid rule from the first column
//!  Bash command                     a bold heading in the color of the rule
//!  Write the tide table             rows with an indent
//!
//! ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌  a dashed rule from the first column
//!  │ cat > tides.py <<'EOF'         rows with a marked cell in the second column
//! ```
//!
//! The marked cell is dim, or it has the red or the green background of a changed
//! line. It holds the gutter of a command or a part of the line number of a file.
//! A row that wrapped and an empty row have it too. The band of a message of the
//! person is gray, so it is not such a mark.

use std::ops::Range;

use super::history::run_at_byte;
use crate::reader::common::is_border;
use crate::reader::input::{CellAttributes, StyleRun, TerminalLine, is_chromatic_color};

const PLAN_HEADING: [&str; 2] = [" Ready to code?", " Here is Claude's plan:"];
/// The heading and its description, also when a narrow panel wraps them.
const MAX_HEADING_ROWS: usize = 12;
/// No screen is higher, so Claude Code draws no more rows again.
const MAX_REPEATED_ROWS: usize = 300;

/// The rows that answered forms left in the text.
#[derive(Debug, Default)]
pub(crate) struct AnsweredForms {
    /// Cleared rows, in ascending order.
    removed: Vec<Range<usize>>,
    /// The first row that a later row can still clear.
    pub(crate) open_start: Option<usize>,
}

impl AnsweredForms {
    pub(crate) fn removed(&self, row: usize) -> bool {
        let after = self.removed.partition_point(|rows| rows.start <= row);
        after > 0 && self.removed[after - 1].contains(&row)
    }

    fn keep_open(&mut self, row: usize) {
        self.open_start = Some(self.open_start.map_or(row, |open| open.min(row)));
    }
}

/// Clears each answered form in `rows`.
pub(crate) fn strip(rows: &mut [String], terms: &[TerminalLine]) -> AnsweredForms {
    let mut forms = AnsweredForms::default();
    let mut idx = 0;
    while idx < rows.len() {
        if !is_solid_rule(&rows[idx]) {
            idx += 1;
            continue;
        }
        if let Some(plan) = plan_start(rows, idx) {
            let Some(end) = (plan..rows.len()).find(|&row| ends_plan(&rows[row])) else {
                forms.keep_open(idx);
                break;
            };
            rows[idx..end].iter_mut().for_each(String::clear);
            forms.removed.push(idx..end);
            idx = end;
            continue;
        }
        let Some(end) = remnant_end(rows, terms, idx) else {
            idx += 1;
            continue;
        };
        let floor = forms.removed.last().map_or(0, |rows| rows.end);
        if !is_answered(&rows[end..]) {
            forms.keep_open(floor.max(idx.saturating_sub(MAX_REPEATED_ROWS)));
            idx = end;
            continue;
        }
        if rows.len() - end < MAX_REPEATED_ROWS {
            forms.keep_open(floor.max(idx.saturating_sub(MAX_REPEATED_ROWS)));
        }
        let start = repeated_start(rows, floor..idx, end);
        rows[start..end].iter_mut().for_each(String::clear);
        forms.removed.push(start..end);
        idx = end;
    }
    forms
}

fn is_solid_rule(row: &str) -> bool {
    row.starts_with('─') && is_border(row)
}

/// The first row below the upper dashed rule of the plan form that starts at `start`.
///
/// Only the program draws a rule from the first column. The text of a request,
/// a reply or a tool result has an indent.
fn plan_start(rows: &[String], start: usize) -> Option<usize> {
    let mut next = start + 1;
    for heading in PLAN_HEADING {
        next = next_text(rows, next)?;
        if rows[next] != heading {
            return None;
        }
        next += 1;
    }
    let rule = next_text(rows, next)?;
    is_dashed_rule(&rows[rule]).then_some(rule + 1)
}

fn next_text(rows: &[String], from: usize) -> Option<usize> {
    (from..rows.len()).find(|&row| !rows[row].is_empty())
}

fn is_dashed_rule(row: &str) -> bool {
    row.chars().count() >= 8 && row.chars().all(|c| c == '╌')
}

/// A plan has an indent of 1 or more, and its other rule is a dashed rule.
/// The answer is a result row or a row that starts in the first column.
fn ends_plan(row: &str) -> bool {
    row.starts_with("  ⎿") || !(row.is_empty() || row.starts_with(' ') || is_dashed_rule(row))
}

/// The row below the part of a form that starts at `start`.
///
/// `None` means that no form starts here, or that the form has its lower rule. Such a form was not cut.
fn remnant_end(rows: &[String], terms: &[TerminalLine], start: usize) -> Option<usize> {
    let heading = start + 1;
    if !is_heading(&terms[start], terms.get(heading)?) {
        return None;
    }
    let limit = rows.len().min(heading + MAX_HEADING_ROWS);
    let rule = (heading..limit)
        .take_while(|&row| rows[row].is_empty() || rows[row].starts_with(' ') || is_dashed_rule(&rows[row]))
        .find(|&row| is_dashed_rule(&rows[row]))?;
    let end = (rule + 1..rows.len())
        .find(|&row| !has_marked_edge(&terms[row]))
        .unwrap_or(rows.len());
    (!rows.get(end).is_some_and(|row| is_dashed_rule(row))).then_some(end)
}

fn is_heading(rule: &TerminalLine, heading: &TerminalLine) -> bool {
    let (Some(rule), Some(text)) = (run_at_byte(rule, 0), run_at_byte(heading, 1)) else {
        return false;
    };
    let mut chars = heading.text.chars();
    chars.next() == Some(' ')
        && chars.next().is_some_and(|c| c != ' ')
        && text.attributes.contains(CellAttributes::BOLD)
        && text.fg == rule.fg
        && is_chromatic_color(rule.fg)
}

fn has_marked_edge(row: &TerminalLine) -> bool {
    let is_marked = |run: &StyleRun| run.attributes.contains(CellAttributes::DIM) || is_chromatic_color(run.bg);
    row.text.starts_with(' ') && run_at_byte(row, 1).is_some_and(is_marked)
}

/// Whether text of the conversation follows. All rows of an open form have an indent, except its rules.
fn is_answered(below: &[String]) -> bool {
    below.iter().any(|row| !is_solid_rule(row) && ends_plan(row))
}

/// The first of the rows directly above a form that also stand directly below it.
///
/// `above` ends at the form and `below` is the first row after it. A call that waited for the answer has
/// its result in the lower copy only.
fn repeated_start(rows: &[String], above: Range<usize>, below: usize) -> usize {
    let start = above.end;
    let Some(below) = next_text(rows, below) else {
        return start;
    };
    let mut end = start;
    while end > above.start && rows[end - 1].is_empty() {
        end -= 1;
    }
    if end > above.start && is_waiting_result(&rows[end - 1]) {
        end -= 1;
    }
    (above.start.max(end.saturating_sub(MAX_REPEATED_ROWS))..end)
        .find(|&row| rows[below..].starts_with(&rows[row..end]))
        .unwrap_or(start)
}

fn is_waiting_result(row: &str) -> bool {
    row.strip_prefix("  ⎿")
        .is_some_and(|text| text.trim_matches([' ', '\u{a0}']) == "Waiting…")
}
