//! The start-screen notice that names a command to open it
//! (`✉ You've got mail · … · /letter to open`), when the page starts below the logo.

use crate::reader::input::TerminalLine;

use super::leading_spaces;

/// The notice wraps on a narrow panel. More rows than this are ordinary text.
const MAX_ROWS: usize = 4;

/// Return the end of the notice that starts at `idx`, the first text row of the page.
///
/// The page can start at any row of the notice, so its glyph is not always there.
/// The last words are: a separator or the row start, then `/<command> to open`.
pub(super) fn open_notice_end(rows: &[TerminalLine], idx: usize) -> Option<usize> {
    let mut end = idx;
    let mut text = String::new();
    for row in &rows[idx..rows.len().min(idx + MAX_ROWS + 1)] {
        let row = row.text.trim_end();
        if row.is_empty() {
            break;
        }
        if leading_spaces(row) != 2 {
            return None;
        }
        if end > idx {
            text.push(' ');
        }
        text.push_str(&row[2..]);
        end += 1;
    }
    (end - idx <= MAX_ROWS && names_command_to_open(&text)).then_some(end)
}

fn names_command_to_open(text: &str) -> bool {
    let Some((before, command)) = text.strip_suffix(" to open").and_then(|text| text.rsplit_once('/')) else {
        return false;
    };
    !command.is_empty()
        && command.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'-')
        && (before.is_empty() || before.ends_with("· "))
}
