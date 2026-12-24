//! The paint that Claude Code gives to the marker of a tool row.
//!
//! The marker of a reply has the color of reply text. The marker of a tool is
//! muted while the tool waits or runs, and has a hue after it. While a tool
//! runs, the marker blinks: in the blank frame a painted space is in the first or
//! the second column. A continuation row of a reply starts with unpainted
//! spaces, so the painted space is the proof of a tool row.

use super::history::{all_visible_runs_match, is_claude_accent_fg, is_muted_fg, run_at_byte};
use crate::reader::common::parse_tool_call;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

/// Put the marker back into each row that shows the blank frame of a tool
/// marker. The row then has the same kind in both frames.
pub(super) fn restore_blank_markers(plain_slice: &mut [String], terminal_slice: &[TerminalLine]) {
    for (plain, line) in plain_slice.iter_mut().zip(terminal_slice) {
        if is_blank_marker_frame(line)
            && let Some(rest) = plain.strip_prefix("  ")
            && (is_bold_label(line, 2) || parse_tool_call(rest).is_some() || collapsed_tool(rest).is_some())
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
    let painted =
        run_at_byte(line, 0).is_some_and(|run| is_muted_fg(run.fg, run.attributes) || is_claude_accent_fg(run.fg));
    painted && is_bold_label(line, first.len_utf8() + 1)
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
