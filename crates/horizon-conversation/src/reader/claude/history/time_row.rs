//! The row with the time and the model that Claude Code writes above each text
//! message in its detailed transcript (CONV-319).

use super::{all_visible_runs_match, is_muted_fg, leading_spaces};
use crate::reader::claude::tool_paint::has_tool_marker;
use crate::reader::common::trim_right;
use crate::reader::input::TerminalLine;

/// Reply text starts in column 2 and result text in column 5. The time row is
/// right-aligned, so its indent is much larger. The width of the window is not
/// used, because an old row keeps its indent after a resize.
const MIN_INDENT: usize = 12;

/// Clear each time row in `rows`. The message below it proves the row, so the
/// same words in a reply or in a result stay.
pub(super) fn strip(rows: &mut [String], terminal_rows: &[TerminalLine]) {
    for (row, pair) in rows.iter_mut().zip(terminal_rows.windows(2)) {
        if is_time_row(&pair[0]) && is_message_start(&pair[1]) {
            row.clear();
        }
    }
}

fn is_time_row(line: &TerminalLine) -> bool {
    leading_spaces(&line.text) >= MIN_INDENT
        && is_time_and_model(&line.text)
        && all_visible_runs_match(line, 0, line.text.len(), |run| is_muted_fg(run.fg, run.attributes))
}

fn is_time_and_model(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let is_time = words.next().is_some_and(
        |word| matches!(word.as_bytes(), [a, b, b':', c, d] if [a, b, c, d].into_iter().all(u8::is_ascii_digit)),
    );
    is_time && matches!(words.next(), Some("AM" | "PM")) && words.next().is_some() && words.next().is_none()
}

/// The marker of a tool has the paint of a tool, and no tool has a time row.
fn is_message_start(line: &TerminalLine) -> bool {
    let text = trim_right(&line.text);
    (matches!(text.as_str(), "●" | "⏺") || text.starts_with("● ") || text.starts_with("⏺ ")) && !has_tool_marker(line)
}
