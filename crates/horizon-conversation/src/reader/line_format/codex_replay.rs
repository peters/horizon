//! The notice that Codex writes above a shortened replay (CONV-153).
//!
//! Codex writes the last part of a long session again when it opens the
//! session and when the width of the terminal changes. It writes one dim
//! notice at the first column, and it starts the replay below the notice,
//! also in the middle of a prompt, a reply or the output of a tool. The rows
//! below the notice are thus the start of a cut window. The rows above it are
//! the banner and a tip, and they are not part of the conversation.

use super::is_all_dim;
use crate::reader::common::trim_right;
use crate::reader::input::TerminalLine;

const NOTICE_START: &str = "Earlier messages are available";
/// The words after the key, which the person can change.
const NOTICE_END: &str = " to view the full transcript";

/// The banner and a tip have fewer rows also in a narrow terminal.
const MAX_ROWS_ABOVE: usize = 64;
const MAX_NOTICE_ROWS: usize = 8;

/// Return the first row below the notice of a shortened replay.
pub(in crate::reader) fn replay_start(rows: &[TerminalLine]) -> Option<usize> {
    let first = rows
        .iter()
        .take(MAX_ROWS_ABOVE)
        .take_while(|line| !line.text.starts_with(['›', '•']))
        .position(|line| line.text.starts_with("Earlier "))?;
    let mut notice = String::new();
    for (idx, line) in rows.iter().enumerate().skip(first).take(MAX_NOTICE_ROWS) {
        let row = trim_right(&line.text);
        if row.is_empty() || row.starts_with(' ') || (line.has_ansi() && !is_all_dim(line)) {
            return None;
        }
        if !notice.is_empty() {
            notice.push(' ');
        }
        notice.push_str(&row);
        if notice.starts_with(NOTICE_START) && notice.ends_with(NOTICE_END) {
            return Some(idx + 1);
        }
    }
    None
}
