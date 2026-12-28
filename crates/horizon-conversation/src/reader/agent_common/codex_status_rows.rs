//! Status and hint rows that Codex draws below its input box.
//!
//! Their words depend on the settings and the state of the program, and a wrapped row can hold only the end of a path.
//! So the place of the rows directly below the box is the proof, not their words. Two rows below a shaded box that
//! does not have this proof are read together as a wrapped status line.

use crate::reader::common::{is_border, is_in_text_column, trim_spaces};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::permission::codex_prompt;
use crate::reader::wrap::{first_word_display_width, str_display_width};

use super::codex::{
    MAX_CODEX_FOOTER_ROWS, is_codex_footer_line, locate_banded_composer, locate_bordered_composer, run_at_byte,
};
use super::full_row_band_bg;

/// Return the first of the rows directly below the live input box, when they are the last rows of the screen.
///
/// A reply stands above the box, so the words of the rows do not matter. Only an open question or list keeps its rows,
/// also with a hint row below it.
#[must_use]
pub(super) fn rows_below_box(terminal_slice: &[TerminalLine], plain_slice: &[String], tail: usize) -> Option<usize> {
    let start = (tail.saturating_sub(MAX_CODEX_FOOTER_ROWS)..tail)
        .rev()
        .take_while(|&row| {
            is_in_text_column(&plain_slice[row])
                && !is_border(&plain_slice[row])
                && full_row_band_bg(&terminal_slice[row]).is_none()
        })
        .last()?;
    let is_box = is_end_of_shaded_box(terminal_slice, plain_slice, start)
        || is_end_of_ruled_box(terminal_slice, plain_slice, start);
    let is_question = |end: usize| codex_prompt(&plain_slice[start..end], &terminal_slice[start..end]).is_some();
    (is_box && !(start + 1..=tail).any(is_question)).then_some(start)
}

/// The marker of the live box is bold and not dim. The box of a sent message has a dim marker, and Codex draws the
/// complete box dim or without bold while another part of its window reads the keys.
fn is_end_of_shaded_box(terminal_slice: &[TerminalLine], plain_slice: &[String], end: usize) -> bool {
    let is_edge = end
        .checked_sub(1)
        .is_some_and(|edge| plain_slice[edge].is_empty() && full_row_band_bg(&terminal_slice[edge]).is_some());
    is_edge
        && locate_banded_composer(terminal_slice, plain_slice, end).is_some_and(|composer| {
            composer.box_end == end
                && run_at_byte(&terminal_slice[composer.prompt_idx], 0).is_some_and(|marker| {
                    marker.attributes.contains(CellAttributes::BOLD) && !marker.attributes.contains(CellAttributes::DIM)
                })
        })
}

/// Codex draws both rules of the box from the left edge and with the same width. A rule in a reply is indented.
fn is_end_of_ruled_box(terminal_slice: &[TerminalLine], plain_slice: &[String], end: usize) -> bool {
    let Some(lower) = end.checked_sub(1).map(|row| &plain_slice[row]) else {
        return false;
    };
    let is_box_rule = !is_in_text_column(lower) && lower.chars().all(|ch| ch == '\u{2500}');
    is_box_rule
        && locate_bordered_composer(terminal_slice, plain_slice, end)
            .is_some_and(|composer| composer.box_end == end && plain_slice[composer.box_start] == *lower)
}

/// Return the row of the open search in the history or in the draft that Codex draws below the input box.
///
/// The search reads the keys, so Enter does not send the text in the box. The history search also shows an earlier
/// message in the box, so the text in it can be exactly the text that somebody wants to send.
#[must_use]
pub(crate) fn open_search<'a>(terminal_slice: &[TerminalLine], plain_slice: &'a [String]) -> Option<&'a str> {
    let is_search = |line: &TerminalLine, plain: &str| {
        trim_spaces(plain).starts_with("reverse-i-search:") || is_draft_search(line, plain)
    };
    let mut rows = terminal_slice.iter().zip(plain_slice);
    rows.find(|(line, plain)| is_search(line, plain))
        .map(|(_, plain)| trim_spaces(plain))
}

/// The search in the draft starts with `/` or `?` in cyan, and its words have another color. A path has one color.
fn is_draft_search(line: &TerminalLine, plain: &str) -> bool {
    plain
        .strip_prefix("  ")
        .is_some_and(|text| text.starts_with(['/', '?']))
        && run_at_byte(line, 2).is_some_and(|mark| (mark.start, mark.end, mark.fg) == (2, 3, TerminalColor::Ansi(6)))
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
