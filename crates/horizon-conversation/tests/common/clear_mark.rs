//! Rows with the mark that Horizon writes when Claude Code clears.
//!
//! Include this file with `#[path]`: only some tests need it.

use horizon_conversation::reader::TerminalLines;

/// The text of the marked row.
pub const MARK: &str = "Conversation cleared";

/// `rows` as a terminal, with the mark on each row that is exactly [`MARK`].
pub fn marked_lines(base_line: u64, rows: &[impl AsRef<str>]) -> TerminalLines {
    let mut input = TerminalLines::from_raw_lines(base_line, rows);
    for (line, row) in input.lines.iter_mut().zip(rows) {
        if row.as_ref() == MARK {
            line.mark_clear();
        }
    }
    input
}
