//! The end of an older Claude Code form that a full repaint left above the
//! form that is open now.

use crate::reader::common::{is_border, trim_spaces};

const FOOTER_STARTS: [&str; 3] = ["esc to cancel", "enter to select", "↑/↓ to navigate"];

/// Whether `lines[idx]` is the key row of a form that another form follows.
///
/// Claude Code draws the rule above a form from the first column and indents
/// the text of a command. Text in a command can thus not hide the lines above
/// it. `lines` must end at the key row of the form that is open now.
#[must_use]
pub(crate) fn ends_earlier_form(lines: &[String], idx: usize) -> bool {
    let Some((footer, below)) = lines.get(idx..).and_then(<[String]>::split_first) else {
        return false;
    };
    let footer = trim_spaces(footer).to_lowercase();
    FOOTER_STARTS.iter().any(|start| footer.starts_with(start))
        && footer.contains("esc to cancel")
        && below
            .iter()
            .find(|line| !trim_spaces(line).is_empty())
            .is_some_and(|line| line.starts_with('─') && is_border(line))
}
