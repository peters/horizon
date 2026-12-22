//! The live Codex status row and the dim detail rows below it (CONV-127).
//! Codex 0.178 writes the running command below the status, for example
//! `  └ /bin/bash -lc '…'`, and continues a long detail on indented rows.

use super::codex_queue::{is_working, without_terminal_note};
use super::codex_tool_rows::is_program_bold;
use super::is_all_dim;
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::input::{
    CellAttributes, ReaderLimits, StyleRun, TerminalColor, TerminalLine, clamp_utf8, is_neutral_foreground,
};
use crate::reader::raw::RawStatus;
use crate::reader::wrap::str_display_width;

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

/// Find a status row that the program cut at the width of its input box
/// `field`, with only its detail rows between it and `end`. A narrow panel
/// can cut the clock and the label too, so the text is no proof. The row
/// must fill the box, end in `…` and have the program's own colors.
pub(super) fn cut_status(
    terminal: &[TerminalLine],
    lines: &[String],
    end: usize,
    field: &TerminalLine,
) -> Option<usize> {
    full_row_band_bg(field)?;
    let width = str_display_width(&field.text);
    (1..=1 + MAX_DETAIL_ROWS)
        .filter_map(|rows| end.checked_sub(rows))
        .find(|&start| {
            str_display_width(&lines[start]) == width
                && has_cut_status_style(&terminal[start])
                && start + 1 + detail_rows(terminal, lines, start + 1, end) == end
        })
}

/// A bold marker and a label in explicit neutral colors, then a dim clock
/// with a bold `esc`. The text of a reply has the default color.
fn has_cut_status_style(row: &TerminalLine) -> bool {
    let text = row.text.trim_end_matches(' ');
    let Some(label) = text.strip_prefix(['•', '◦']).and_then(|rest| rest.strip_prefix(' ')) else {
        return false;
    };
    if row.has_links() || !label.starts_with(char::is_alphabetic) || !text.ends_with('…') {
        return false;
    }
    let label_start = text.len() - label.len();
    let explicit = |fg| fg != TerminalColor::DefaultForeground && is_neutral_foreground(fg);
    let mut runs = row.runs.iter().filter_map(|run| {
        let part = text.get(run.start..run.end.min(text.len()))?;
        (!part.trim().is_empty()).then_some((run, part.trim_end_matches('…')))
    });
    let marker = runs
        .next()
        .is_some_and(|(run, _)| run.end < label_start && run.attributes == CellAttributes::BOLD && explicit(run.fg));
    let plain = |run: &StyleRun| run.attributes.is_empty() && explicit(run.fg);
    marker
        && runs
            .next()
            .is_some_and(|(run, _)| run.start == label_start && plain(run))
        && runs.all(|(run, part)| {
            part.trim().is_empty()
                || plain(run)
                || run.attributes == CellAttributes::DIM
                || (run.attributes == CellAttributes::BOLD && explicit(run.fg) && "esc".starts_with(part))
        })
}

/// The status text without a background terminal note.
pub(super) fn status_text(lines: &[String], idx: usize) -> Option<RawStatus> {
    let (symbol, text) = without_terminal_note(lines.get(idx)?).split_once(' ')?;
    Some(RawStatus {
        symbol: symbol.to_owned(),
        text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
    })
}
