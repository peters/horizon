//! Status line that Codex wraps to two rows below its input box.
//!
//! `codex-cli` 0.180 cuts the status line to one row while the box is empty. While the box holds text, the line takes
//! up to two rows, and the lower row can hold only the end of a path. Such a row does not read as a status line, so
//! the two rows are read together.

use crate::reader::input::TerminalLine;
use crate::reader::wrap::{first_word_display_width, str_display_width};

use super::codex::is_codex_footer_line;
use super::full_row_band_bg;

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
