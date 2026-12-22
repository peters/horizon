//! The row that Claude Code shows between a tool call and its dialog.
//!
//! Before a dialog opens, `  Waiting for permission…` replaces the live
//! status for some frames. It is program state and never text of the reply.

use super::tool_paint::is_muted_program_row;
use crate::reader::common::is_border;
use crate::reader::input::{ReaderLimits, TerminalLine, clamp_utf8};
use crate::reader::raw::RawStatus;

/// A waiting row at the end of the body.
pub(super) struct WaitingRow {
    /// End of the transcript above the row.
    pub(super) body_end: usize,
    pub(super) status: RawStatus,
}

/// Find the waiting row. It is the last row of the body, directly above the
/// top rule of the input field, with a blank row above it. Each of its cells is
/// muted and its text ends with an ellipsis.
#[must_use]
pub(super) fn find(plain_slice: &[String], terminal_slice: &[TerminalLine], body_end: usize) -> Option<WaitingRow> {
    let idx = body_end.checked_sub(1)?;
    let plain = plain_slice.get(idx)?;
    let is_waiting = plain.ends_with('…')
        && plain_slice.get(body_end).is_some_and(|next| is_border(next))
        && idx.checked_sub(1).is_none_or(|above| plain_slice[above].is_empty())
        && is_muted_program_row(&terminal_slice[idx]);
    is_waiting.then(|| WaitingRow {
        body_end: plain_slice[..idx]
            .iter()
            .rposition(|row| !row.is_empty())
            .map_or(0, |last| last + 1),
        status: RawStatus {
            symbol: "✽".to_owned(),
            text: clamp_utf8(plain.trim_start(), ReaderLimits::MAX_STATUS_BYTES).to_owned(),
        },
    })
}
