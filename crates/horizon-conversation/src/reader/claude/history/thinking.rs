//! The text of a thinking that Claude Code writes in its detailed transcript
//! and with the verbose option (CONV-321).

use super::{all_visible_runs_match, is_muted_fg};
use crate::reader::claude::is_result_hook;
use crate::reader::common::is_in_text_column;
use crate::reader::input::TerminalLine;

const MARKER: &str = "∴";

/// Clear each thinking in `rows`: from its marker to the next row that belongs
/// to something else.
pub(super) fn strip(rows: &mut [String], terminal_rows: &[TerminalLine]) {
    let mut in_thinking = false;
    let mut after_gap = true;
    for (row, line) in rows.iter_mut().zip(terminal_rows) {
        if after_gap && is_start(row, line) {
            in_thinking = true;
        } else if ends_thinking(row) {
            in_thinking = false;
        }
        after_gap = row.is_empty();
        if in_thinking {
            row.clear();
        }
    }
}

/// Only the marker has a constant paint: a thinking can hold code and links.
fn is_start(row: &str, line: &TerminalLine) -> bool {
    row.strip_prefix(MARKER).is_some_and(|text| text.starts_with(' '))
        && all_visible_runs_match(line, 0, MARKER.len(), |run| is_muted_fg(run.fg, run.attributes))
}

/// The rows of a thinking are blank or in the text column. The result of a call
/// that the program did not accept is directly below it, without a call row.
fn ends_thinking(row: &str) -> bool {
    !row.is_empty() && (!is_in_text_column(row) || is_result_hook(row))
}
