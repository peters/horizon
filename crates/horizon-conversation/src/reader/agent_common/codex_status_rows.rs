//! Status line that Codex wraps below its input box.
//!
//! A wrapped row can hold only the end of a path, so it does not read as a status line. Below a box with drawn rules,
//! the place of the rows is the proof. A shaded box has no drawn edge: there, two rows are read together.

use crate::reader::common::{is_border, is_in_text_column};
use crate::reader::input::TerminalLine;
use crate::reader::permission::codex_prompt;
use crate::reader::wrap::{first_word_display_width, str_display_width};

use super::codex::{MAX_CODEX_FOOTER_ROWS, is_codex_footer_line, locate_bordered_composer};
use super::full_row_band_bg;

/// Return the first of the rows below the lower rule of a drawn input box, when they are the last rows of the screen.
///
/// Codex draws both rules of the box from the left edge and with the same width. A rule in a reply is indented, and a
/// reply stands above the box, so the words of the rows do not matter. Only an open question or list keeps its rows.
#[must_use]
pub(super) fn rows_below_ruled_box(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    tail: usize,
) -> Option<usize> {
    let start = (tail.saturating_sub(MAX_CODEX_FOOTER_ROWS)..tail)
        .rev()
        .take_while(|&row| is_in_text_column(&plain_slice[row]) && !is_border(&plain_slice[row]))
        .last()?;
    let lower = &plain_slice[start.checked_sub(1)?];
    let is_box_rule = !is_in_text_column(lower) && lower.chars().all(|ch| ch == '\u{2500}');
    let composer = locate_bordered_composer(terminal_slice, plain_slice, start).filter(|_| is_box_rule)?;
    let is_box = composer.box_end == start && plain_slice[composer.box_start] == *lower;
    (is_box && codex_prompt(&plain_slice[start..tail], &terminal_slice[start..tail]).is_none()).then_some(start)
}

/// Return the upper row of the wrapped status line that `row` is a part of.
#[must_use]
pub(super) fn wrapped_status_start(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    row: usize,
) -> Option<usize> {
    [Some(row), row.checked_sub(1)]
        .into_iter()
        .flatten()
        .find(|&upper| is_wrapped_status(terminal_slice, plain_slice, upper))
}

/// Both rows stand directly below the shaded box, the width of the window forces the break between them, and only
/// together they read as a status line.
fn is_wrapped_status(terminal_slice: &[TerminalLine], plain_slice: &[String], upper: usize) -> bool {
    let Some(rows) = upper.checked_sub(1).map(|box_end| box_end..box_end + 3) else {
        return false;
    };
    let (Some([edge_line, upper_line, lower_line]), Some([edge, upper, lower])) =
        (terminal_slice.get(rows.clone()), plain_slice.get(rows))
    else {
        return false;
    };
    let is_below_box = edge.is_empty() && full_row_band_bg(edge_line).is_some();
    if !is_below_box || !has_status_indent(upper) || !has_status_indent(lower) || full_row_band_bg(lower_line).is_some()
    {
        return false;
    }
    let gap = if upper.ends_with(['/', '-']) { "" } else { " " };
    let columns = str_display_width(&edge_line.text);
    str_display_width(upper) + gap.len() + first_word_display_width(lower) > columns
        && is_codex_footer_line(&format!("{upper}{gap}{}", lower.trim_start()), upper_line)
}

fn has_status_indent(row: &str) -> bool {
    row.strip_prefix("  ")
        .is_some_and(|text| !text.is_empty() && !text.starts_with(' '))
}
