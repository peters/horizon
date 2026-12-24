//! The path of the plan file above a question form.
//!
//! In plan mode Claude Code draws a rule and `Planning: <path>` above the tabs
//! of a question form. When the form is taller than the panel, these rows go to
//! the scrollback and stay there after the answer.

use std::ops::Range;

use super::tool_paint::is_muted_program_row;
use crate::reader::TerminalLine;
use crate::reader::common::is_border;

const LABEL: &str = "  Planning:";
const FILE_END: &str = ".md";

/// The rows that show the path of a plan file.
#[derive(Debug, Default)]
pub(crate) struct PlanFileLines {
    /// Cleared rows, in ascending order.
    removed: Vec<Range<usize>>,
}

impl PlanFileLines {
    pub(crate) fn removed(&self, row: usize) -> bool {
        let after = self.removed.partition_point(|rows| rows.start <= row);
        after > 0 && self.removed[after - 1].contains(&row)
    }
}

/// Clears each label of a plan file in `rows` and the wrapped rows of its path.
pub(crate) fn strip(rows: &mut [String], terminal_rows: &[TerminalLine]) -> PlanFileLines {
    let mut lines = PlanFileLines::default();
    for start in 1..rows.len() {
        if !(is_program_rule(&rows[start - 1]) && is_label(&rows[start]) && is_muted_program_row(&terminal_rows[start]))
        {
            continue;
        }
        let mut end = start + 1;
        while end < rows.len() && !rows[end - 1].ends_with(FILE_END) && is_muted_program_row(&terminal_rows[end]) {
            end += 1;
        }
        rows[start..end].iter_mut().for_each(String::clear);
        lines.removed.push(start..end);
    }
    lines
}

/// Only the program draws a rule from the first column. The text of a request,
/// a reply or a tool result has an indent.
fn is_program_rule(row: &str) -> bool {
    row.starts_with('─') && is_border(row)
}

fn is_label(row: &str) -> bool {
    row.strip_prefix(LABEL)
        .is_some_and(|path| path.is_empty() || path.starts_with(' '))
}
