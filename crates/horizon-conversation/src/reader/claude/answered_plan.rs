//! The part of an answered plan form that stays in the scrollback.
//!
//! Claude Code erases an answered form only on the screen. The rows of a long
//! plan that were above the screen stay, and the row of the answer follows
//! them directly.

use std::ops::Range;

use crate::reader::common::is_border;

const HEADING: [&str; 2] = [" Ready to code?", " Here is Claude's plan:"];

/// The rows that answered plan forms left in the text.
#[derive(Debug, Default)]
pub(crate) struct AnsweredPlans {
    /// Cleared rows, in ascending order.
    removed: Vec<Range<usize>>,
    /// The first row of a form without an end. A later answer can end it.
    pub(crate) open_start: Option<usize>,
}

impl AnsweredPlans {
    pub(crate) fn removed(&self, row: usize) -> bool {
        let after = self.removed.partition_point(|rows| rows.start <= row);
        after > 0 && self.removed[after - 1].contains(&row)
    }
}

/// Clears each answered plan form in `rows`.
pub(crate) fn strip(rows: &mut [String]) -> AnsweredPlans {
    let mut plans = AnsweredPlans::default();
    let mut idx = 0;
    while idx < rows.len() {
        let Some(plan) = plan_start(rows, idx) else {
            idx += 1;
            continue;
        };
        let Some(end) = (plan..rows.len()).find(|&row| ends_form(&rows[row])) else {
            plans.open_start = Some(idx);
            break;
        };
        rows[idx..end].iter_mut().for_each(String::clear);
        plans.removed.push(idx..end);
        idx = end;
    }
    plans
}

/// The first row below the upper dashed rule of the form that starts at `start`.
///
/// Only the program draws a rule from the first column. The text of a request,
/// a reply or a tool result has an indent.
fn plan_start(rows: &[String], start: usize) -> Option<usize> {
    if !(rows[start].starts_with('─') && is_border(&rows[start])) {
        return None;
    }
    let mut next = start + 1;
    for heading in HEADING {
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

/// The form has an indent of 1 or more, and its other rule is a dashed rule.
/// The answer is a result row or a row that starts in the first column.
fn ends_form(row: &str) -> bool {
    row.starts_with("  ⎿") || !(row.is_empty() || row.starts_with(' ') || is_dashed_rule(row))
}
