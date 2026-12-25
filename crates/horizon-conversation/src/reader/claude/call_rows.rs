//! The rows below a `Name(...)` row that are a part of its argument.
//!
//! Claude Code puts each next line of a command six columns in, and it keeps
//! the empty lines of the command. It puts each wrapped row of another argument
//! two columns in, without an empty row. The text of a result and the rest of an
//! erased box are five columns in, and the text of a reply is two columns in.

use super::marker::is_call_row;
use super::tool_paint::has_call_paint;
use crate::reader::input::TerminalLine;

const COMMAND_INDENT: &str = "      ";
const WRAPPED_INDENT: &str = "  ";

/// The last tool row with a `Name(...)` label.
#[derive(Default)]
pub(super) struct CallRows {
    line: Option<u64>,
    /// The paint proves the call, and no empty row is below it.
    is_unbroken: bool,
}

impl CallRows {
    pub(super) fn start(&mut self, row: &str, line: &TerminalLine, line_no: u64) {
        self.line = is_call_row(row).then_some(line_no);
        self.is_unbroken = has_call_paint(line);
    }

    pub(super) fn end_wrapped_rows(&mut self) {
        self.is_unbroken = false;
    }

    /// Return `true` when `row`, below the tool row at `line_no`, is a part of
    /// its argument.
    #[must_use]
    pub(super) fn contain(&self, row: &str, line_no: u64) -> bool {
        let is_wrapped_row = || {
            row.strip_prefix(WRAPPED_INDENT)
                .is_some_and(|text| !text.starts_with(' '))
        };
        self.line == Some(line_no) && (row.starts_with(COMMAND_INDENT) || self.is_unbroken && is_wrapped_row())
    }
}
