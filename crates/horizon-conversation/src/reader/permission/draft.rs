//! The Claude Code permission prompt that is open above a message field with text.
//!
//! When the field holds text, Claude Code draws the field below the open menu, and the field has the keyboard:
//!
//! ```text
//! ────────────────────────────────────────────
//!  Bash command
//!  List the harbor files
//! ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
//!  ls harbor
//! ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
//!
//!  Do you want to proceed?
//!    1. Yes
//!    2. No
//!
//!   Send or clear your message to answer · ctrl+s to stash
//!
//! ────────────────────────────────────────────
//! ❯ tell me more
//! ────────────────────────────────────────────
//! ```
//!
//! The key `1` goes into the text here, so the prompt has no options in the document, and the person answers in
//! the terminal.

use super::frame::claude_form_frame;
use super::parse_claude_permission;
use crate::model::PermissionPrompt;
use crate::reader::claude::input_box_span;
use crate::reader::common::{is_border, trim_spaces};
use crate::reader::input::TerminalLine;

const HINT: &str = "Send or clear your message to answer";
/// A narrow panel wraps the hint.
const MAX_HINT_ROWS: usize = 3;

/// Reads the menu above the message field at the end of `lines`, and gives its first row.
///
/// The hint alone proves nothing, because a reply can hold its words. The rows above it must be a complete form
/// below an opening rule, and no option may have the cursor.
pub(crate) fn menu_above_draft(terms: &[TerminalLine], lines: &[String]) -> Option<(usize, PermissionPrompt)> {
    let (field, _) = input_box_span(lines, terms)?;
    let hint = hint_start(&lines[..field])?;
    let last = lines[..hint].iter().rposition(|row| !is_blank(row))?;
    let start = claude_form_frame(lines, last)?.start;
    let (first, mut prompt) = parse_claude_permission(&lines[start..=last], &terms[start..=last], true, 0)?;
    let title = prompt.title.to_lowercase();
    if !title.starts_with("do you want to ") && !title.starts_with("would you like to ") {
        return None;
    }
    prompt.options.clear();
    Some((start + first, prompt))
}

/// The first row of the hint, when the hint is the last text in `above`.
fn hint_start(above: &[String]) -> Option<usize> {
    let last = above.iter().rposition(|row| !is_blank(row))?;
    let blank = above[..last].iter().rposition(|row| is_blank(row))?;
    let rows = &above[blank + 1..=last];
    if rows.len() > MAX_HINT_ROWS || rows.iter().any(|row| is_border(row) || !row.starts_with(' ')) {
        return None;
    }
    let text: Vec<&str> = rows.iter().map(|row| trim_spaces(row)).collect();
    let rest = text.join(" ");
    let rest = rest.strip_prefix(HINT)?;
    (rest.is_empty() || rest.starts_with(" · ")).then_some(blank + 1)
}

fn is_blank(row: &str) -> bool {
    row.trim().is_empty()
}
