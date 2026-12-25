//! The rows of the Claude Code form that is open at the end of the terminal.
//!
//! A form of any length starts below a solid rule in the first column. Its payload (a plan, a command or a
//! diff) stands between two dashed rules in the first column. Claude Code indents each row of text in the form,
//! so a payload can hold any character, but it cannot draw a rule that this module accepts.

use super::body::is_dashed_rule;
use crate::reader::common::{is_border, trim_spaces};

/// The longest form that the reader follows upward. A longer form falls back to the last
/// [`super::TAIL_SCAN_LIMIT`] rows, and **Allow** then stays in the terminal.
const FORM_SCAN_LIMIT: usize = 2000;

pub(super) struct FormFrame {
    /// The row below the opening rule.
    pub(super) start: usize,
    /// Whether both dashed rules of the payload are there.
    pub(super) has_payload: bool,
}

/// Follows the form that ends at `lines[last_idx]` up to its opening rule.
pub(super) fn claude_form_frame(lines: &[String], last_idx: usize) -> Option<FormFrame> {
    let first = last_idx.saturating_sub(FORM_SCAN_LIMIT);
    let mut dashed_rules = 0usize;
    for idx in (first..=last_idx).rev() {
        let line = &lines[idx];
        if is_dashed_rule(line) {
            dashed_rules += 1;
        } else if is_opening_rule(line) {
            if !is_lower_plan_rule(&lines[first..=last_idx], idx - first) {
                return Some(FormFrame {
                    start: idx + 1,
                    has_payload: dashed_rules >= 2,
                });
            }
        } else if !line.is_empty() && !line.starts_with(' ') {
            return None;
        }
    }
    None
}

/// Whether `line` is a solid rule in the first column, which opens a form.
pub(super) fn is_opening_rule(line: &str) -> bool {
    line.starts_with('─') && is_border(line)
}

/// Whether the solid rule at `idx` is the one between the plan and its question.
///
/// The question may not be there yet while the terminal draws the form.
fn is_lower_plan_rule(rows: &[String], idx: usize) -> bool {
    let has_text = |line: &&String| !line.trim().is_empty();
    let below = rows[idx + 1..].iter().find(has_text);
    rows[..idx]
        .iter()
        .rfind(has_text)
        .is_some_and(|line| is_dashed_rule(line))
        && below.is_none_or(|line| trim_spaces(line).eq_ignore_ascii_case("would you like to proceed?"))
}
