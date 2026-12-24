//! Proof for the text of a submitted Codex message in a neutral RGB band.

use super::codex::run_at_byte;
use super::full_row_band_bg;
use crate::reader::input::{CellAttributes, StyleRun, TerminalLine};

const PICTURE_START: &str = "[Image #";

/// Return `true` when the text after `marker` begins in the color of the
/// marker, neither bold nor dim.
///
/// Only pictures at the start can have another color, and the first text after
/// them must have the color of the marker. Codex paints `[Image #n]` in the
/// accent color of its theme, so this color is not compared with a fixed value.
pub(super) fn has_submitted_text(line: &TerminalLine, next: Option<&TerminalLine>, marker: &StyleRun) -> bool {
    let row_end = line.text.trim_end().len();
    let text = |run: &StyleRun| line.text.get(run.start..run.end).unwrap_or_default();
    let is_normal = |run: &StyleRun| !run.attributes.intersects(CellAttributes::BOLD | CellAttributes::DIM);
    let is_text = |run: &StyleRun| run.fg == marker.fg && is_normal(run);
    let is_pictures = |run: &StyleRun| {
        let whole = text(run).strip_suffix("[Image").filter(|_| {
            run.end == row_end
                && next.is_some_and(|row| full_row_band_bg(row) == Some(marker.bg) && has_rest_of_picture(row, run))
        });
        is_normal(run) && is_only_pictures(whole.unwrap_or(text(run)))
    };
    let mut runs = line.runs.iter().filter(|run| run.start >= marker.end);
    runs.next().is_some_and(|first| {
        is_text(first)
            || (text(first).starts_with(PICTURE_START)
                && is_pictures(first)
                && runs
                    .find(|run| !is_pictures(run) && !text(run).trim().is_empty())
                    .is_none_or(is_text))
    })
}

/// Return `true` when `text` is only `[Image #n]`, one or more times. Codex
/// puts no blank between two pictures from the clipboard.
fn is_only_pictures(mut text: &str) -> bool {
    while let Some(rest) = text.strip_prefix(PICTURE_START).and_then(after_picture_number) {
        text = rest;
    }
    text.is_empty()
}

/// Return `true` when `row` goes on with the `#n]` of the picture that `cut`
/// begins. Codex wraps a message also at the blank in `[Image #n]`.
fn has_rest_of_picture(row: &TerminalLine, cut: &StyleRun) -> bool {
    const INDENT: &str = "  ";
    row.text.starts_with(INDENT)
        && run_at_byte(row, INDENT.len()).is_some_and(|rest| {
            (rest.fg, rest.attributes) == (cut.fg, cut.attributes)
                && row
                    .text
                    .get(INDENT.len()..rest.end)
                    .and_then(|text| text.strip_prefix('#'))
                    .and_then(after_picture_number)
                    .is_some()
        })
}

/// Return the text after `n]`, where `n` is a number from 1.
fn after_picture_number(text: &str) -> Option<&str> {
    let (number, rest) = text.split_once(']')?;
    let is_number = !number.is_empty() && !number.starts_with('0') && number.bytes().all(|byte| byte.is_ascii_digit());
    is_number.then_some(rest)
}
