//! The live Codex status row and the dim detail rows below it (CONV-127).
//! Codex 0.178 writes the running command below the status, for example
//! `  └ /bin/bash -lc '…'`, and continues a long detail on indented rows.

use super::codex_queue::{is_working, without_terminal_note};
use super::codex_tool_rows::is_program_bold;
use super::is_all_dim;
use crate::reader::input::{ReaderLimits, TerminalLine, clamp_utf8};
use crate::reader::raw::RawStatus;

pub(super) const MAX_DETAIL_ROWS: usize = 3;

/// Return the rows of a live status that starts at `start`: the status row
/// and its detail rows before `end`. The program writes the `esc` of the
/// interrupt hint in bold, which a quoted status in a reply does not have.
pub(super) fn live_status_rows(terminal: &[TerminalLine], lines: &[String], start: usize, end: usize) -> Option<usize> {
    let row = terminal.get(start)?;
    if start >= end || !is_working(terminal, lines, start, start + 1, "") {
        return None;
    }
    let esc = without_terminal_note(row.text.trim_end())
        .strip_suffix("esc to interrupt)")?
        .len();
    is_program_bold(row, esc, esc + "esc".len()).then(|| 1 + detail_rows(terminal, lines, start + 1, end))
}

/// Count the dim detail rows from `first`: one `  └ ` row and at most two
/// indented rows after it. A link or a row that is not dim ends the detail.
pub(super) fn detail_rows(terminal: &[TerminalLine], lines: &[String], first: usize, end: usize) -> usize {
    let mut count = 0;
    while count < MAX_DETAIL_ROWS && first + count < end.min(lines.len()) {
        let idx = first + count;
        let prefix = if count == 0 { "  └ " } else { "    " };
        let has_text = lines[idx]
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.trim().is_empty() && !rest.starts_with(' '));
        if !has_text || !is_all_dim(&terminal[idx]) || terminal[idx].has_links() {
            break;
        }
        count += 1;
    }
    count
}

/// The status text without a background terminal note.
pub(super) fn status_text(lines: &[String], idx: usize) -> Option<RawStatus> {
    let (symbol, text) = without_terminal_note(lines.get(idx)?).split_once(' ')?;
    Some(RawStatus {
        symbol: symbol.to_owned(),
        text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
    })
}
