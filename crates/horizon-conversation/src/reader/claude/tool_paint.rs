//! The paint that Claude Code gives to the marker of a tool row.
//!
//! The marker of a reply has the color of reply text. The marker of a tool is
//! muted while the tool waits or runs, and has a hue after it. While a tool
//! runs, the marker blinks: in the blank frame a painted space is in the first or
//! the second column. A continuation row of a reply starts with unpainted
//! spaces, so the painted space is the proof of a tool row.

use super::history::{all_visible_runs_match, is_claude_accent_fg, is_muted_fg, run_at_byte};
use super::marker::parse_call_label;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

/// Put the marker back into each row that shows the blank frame of a tool
/// marker. The row then has the same kind in both frames.
pub(super) fn restore_blank_markers(plain_slice: &mut [String], terminal_slice: &[TerminalLine]) {
    for (plain, line) in plain_slice.iter_mut().zip(terminal_slice) {
        if is_blank_marker_frame(line)
            && let Some(rest) = plain.strip_prefix("  ")
            && (is_bold_label(line, 2) || parse_call_label(rest).is_some() || collapsed_tool(rest).is_some())
        {
            *plain = format!("● {rest}");
        }
    }
}

/// Return `true` when the row is a tool label without an argument, for example
/// `● Updated plan`: the marker has the paint of a tool and each word is bold.
#[must_use]
pub(super) fn is_bold_tool_row(line: &TerminalLine) -> bool {
    let Some(first) = line.text.chars().next() else {
        return false;
    };
    has_tool_marker(line) && is_bold_label(line, first.len_utf8() + 1)
}

/// Return `true` when the marker has the paint of a tool: muted, or a hue.
#[must_use]
pub(super) fn has_tool_marker(line: &TerminalLine) -> bool {
    run_at_byte(line, 0).is_some_and(|run| is_muted_fg(run.fg, run.attributes) || is_claude_accent_fg(run.fg))
}

/// Return whether the paint of a `● name(...)` row is the paint of a tool, or
/// `None` when the row has no paint that decides.
///
/// The color of the marker decides. For a marker without a color, the name
/// decides: Claude Code gives the name of a tool bold cells and the bracket
/// after it normal cells.
#[must_use]
pub(super) fn call_row_paint(line: &TerminalLine) -> Option<bool> {
    let start = line.text.chars().next()?.len_utf8() + 1;
    let open = line.text.find('(')?;
    if has_tool_marker(line) {
        return Some(true);
    }
    if run_at_byte(line, 0).is_some_and(|run| run.fg != TerminalColor::DefaultForeground) {
        return Some(false);
    }
    let is_bold =
        |start, end| all_visible_runs_match(line, start, end, |run| run.attributes.contains(CellAttributes::BOLD));
    (is_bold(start, open) && !is_bold(open, open + 1)).then_some(true)
}

/// Return `true` when the paint of a tool row, in one of the two frames of its
/// marker, proves that the row is a call.
#[must_use]
pub(super) fn has_call_paint(line: &TerminalLine) -> bool {
    is_blank_marker_frame(line) || call_row_paint(line) == Some(true)
}

/// Return `true` when the rows have paint. The blank frame of a tool marker
/// then has paint too. Restored plain text has none.
#[must_use]
pub(super) fn has_paint(rows: &[TerminalLine]) -> bool {
    rows.iter().any(TerminalLine::has_ansi)
}

/// Return `true` when each visible cell of a row with exactly two leading
/// spaces is muted. Rows of a tool result have a deeper indent.
#[must_use]
pub(super) fn is_muted_program_row(line: &TerminalLine) -> bool {
    line.text
        .strip_prefix("  ")
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with([' ', '⎿']))
        && all_visible_runs_match(line, 2, line.text.len(), |run| is_muted_fg(run.fg, run.attributes))
}

fn is_blank_marker_frame(line: &TerminalLine) -> bool {
    let Some(rest) = line.text.strip_prefix("  ") else {
        return false;
    };
    !rest.starts_with(' ')
        && [0, 1].into_iter().any(|column| {
            run_at_byte(line, column).is_some_and(|run| {
                run.end <= 2 && run.bg == TerminalColor::DefaultBackground && is_muted_fg(run.fg, run.attributes)
            })
        })
}

fn is_bold_label(line: &TerminalLine, start: usize) -> bool {
    all_visible_runs_match(line, start, line.text.len(), |run| {
        run.attributes.contains(CellAttributes::BOLD)
    })
}
