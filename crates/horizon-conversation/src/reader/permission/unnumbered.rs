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

use crate::model::DocumentLimits;
use crate::reader::common::trim_spaces;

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
