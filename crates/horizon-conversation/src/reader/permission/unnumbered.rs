//! The Claude Code permission prompt whose options have no numbers.
//!
//! Claude Code draws it when auto mode cannot check an action:
//!
//! ```text
//!  Do you want to proceed?
//!  ❯ No
//!    Yes
//!
//!  tab to amend · esc to cancel
//! ```
//!
//! No single key selects **Yes** here. The prompt therefore has no options in the document, and the person
//! answers in the terminal.

use super::rows::{has_question_frame, without_command_gutter};
use super::{clamp_text, classify_claude_prompt, find_prompt_block_start};
use crate::model::{DocumentLimits, PermissionPrompt};
use crate::reader::common::trim_spaces;
use crate::reader::input::TerminalLine;

/// The question row above options without numbers, when such options end `tail`.
///
/// Each option row starts with yes or no, and exactly one row has the marker. Any other row between the
/// question and the key row means that this is another prompt.
pub(super) fn question_above_unnumbered_options(tail: &[String]) -> Option<usize> {
    let (footer, above) = tail.split_last()?;
    if !footer.to_lowercase().contains("esc to cancel") {
        return None;
    }
    let last = above
        .iter()
        .rposition(|line| !line.trim().is_empty() && !is_hidden_rows_note(line))?;
    let mut options = 0usize;
    let mut markers = 0usize;
    for (idx, line) in above[..=last].iter().enumerate().rev() {
        let row = trim_spaces(line);
        let label = row.strip_prefix('❯');
        if is_yes_or_no(label.map_or(row, trim_spaces)) {
            options += 1;
            markers += usize::from(label.is_some());
            if options > DocumentLimits::MAX_PERMISSION_OPTIONS {
                return None;
            }
            continue;
        }
        return (options >= 2 && markers == 1 && line.starts_with(' ') && row.ends_with('?')).then_some(idx);
    }
    None
}

pub(super) fn claude_prompt_without_numbers(
    tail: &[String],
    term_tail: &[TerminalLine],
    question_idx: usize,
) -> Option<(usize, PermissionPrompt)> {
    if has_question_frame(&tail[..question_idx]) {
        return None;
    }
    let plain = without_command_gutter(tail, question_idx);
    let start = find_prompt_block_start(&plain, question_idx);
    let title = trim_spaces(&plain[question_idx]);
    let (kind, target, description, fields, code) =
        classify_claude_prompt(title, &plain[start..question_idx], &term_tail[start..question_idx], &[]);
    Some((
        start,
        PermissionPrompt {
            kind,
            title: clamp_text(title),
            target: target.map(|t| clamp_text(&t)),
            environment: None,
            description: description.map(|d| clamp_text(&d)),
            fields,
            code,
            options: Vec::new(),
            default_option: None,
        },
    ))
}

fn is_yes_or_no(label: &str) -> bool {
    let word = label.split(|character: char| !character.is_alphanumeric()).next();
    matches!(word, Some("Yes" | "No"))
}

/// `↑ 43 more lines` stands above the key row of a form that is taller than the panel.
fn is_hidden_rows_note(line: &str) -> bool {
    let row = trim_spaces(line);
    row.strip_prefix("↑ ")
        .and_then(|rest| {
            rest.strip_suffix(" more lines")
                .or_else(|| rest.strip_suffix(" more line"))
        })
        .is_some_and(|count| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit() || byte == b','))
}
