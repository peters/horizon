//! Row repairs for prompts that a program draws with a gutter or wraps.

use std::borrow::Cow;
use std::ops::Range;

use super::NumberedOption;
use super::body::is_dashed_rule;
use super::option_rows::glue;
use crate::reader::common::trim_spaces;
use crate::reader::input::TerminalLine;
use crate::reader::wrap::{first_word_display_width, str_display_width as display_width};

pub(super) const COMMAND_GUTTER: &str = " │";

/// Claude Code and Codex keep one or two free columns at the right edge.
const RIGHT_MARGIN: usize = 2;

/// The rows between the outer dashed rules above the options.
fn ruled_rows(above: &[String]) -> Option<Range<usize>> {
    let first = above.iter().position(|line| is_dashed_rule(line))?;
    let last = above.iter().rposition(|line| is_dashed_rule(line))?;
    (first + 1 < last).then(|| first + 1..last)
}

/// Whether the frame of a question box stands above the options.
///
/// A question box never stands between dashed rules. The rows there are the
/// command or the payload, and these can hold any character. `can_hold_note`
/// tells that the form can have a note below the lower rule. Claude Code draws
/// the gutter of a command before each row of it. A box also has corners.
pub(super) fn has_question_frame(above: &[String], can_hold_note: bool) -> bool {
    let ruled = ruled_rows(above);
    let is_known = |idx: usize, line: &str| {
        ruled.as_ref().is_some_and(|ruled| {
            ruled.contains(&idx) || (can_hold_note && idx > ruled.end && line.starts_with(COMMAND_GUTTER))
        })
    };
    above
        .iter()
        .enumerate()
        .filter(|(idx, line)| !is_known(*idx, line))
        .any(|(_, line)| trim_spaces(line).starts_with(['┌', '╭', '│', '└', '╰']))
}

/// Drops the gutter that Claude Code draws before each row of a command.
///
/// Only the rows between the dashed rules above the options can have it, and
/// only when each of them has it.
pub(super) fn without_command_gutter(tail: &[String], first_option: usize) -> Cow<'_, [String]> {
    let Some(ruled) = ruled_rows(&tail[..first_option]) else {
        return Cow::Borrowed(tail);
    };
    let rows: Option<Vec<String>> = tail[ruled.clone()]
        .iter()
        .map(|line| {
            let rest = line.strip_prefix(COMMAND_GUTTER)?;
            (rest.is_empty() || rest.starts_with(' ')).then(|| rest.to_owned())
        })
        .collect();
    let Some(rows) = rows else {
        return Cow::Borrowed(tail);
    };
    let mut plain = tail.to_vec();
    plain.splice(ruled, rows);
    Cow::Owned(plain)
}

/// Adds the wrapped rows of an option to its label.
///
/// A row belongs to the option above it when it starts below the label and its
/// first word had no room left on the row above. A key hint below an option
/// starts at the same column, but the row above it still has room.
///
/// `codex_command` is the command of a Codex menu. It tells where Codex cut a word and dropped no space.
pub(super) fn join_wrapped_labels(
    options: &mut [NumberedOption],
    tail: &[String],
    terms: &[TerminalLine],
    codex_command: Option<&str>,
) {
    let width = terms.iter().map(|line| display_width(&line.text)).max().unwrap_or(0);
    for option in options {
        let Some(column) = label_column(&tail[option.line_idx]) else {
            continue;
        };
        for pair in tail[option.line_idx..].windows(2) {
            let indent = pair[1].bytes().take_while(|&byte| byte == b' ').count();
            let text = trim_spaces(&pair[1]);
            let used = display_width(pair[0].trim_end());
            if indent != column || text.is_empty() || used + 1 + first_word_display_width(text) + RIGHT_MARGIN <= width
            {
                break;
            }
            let glue = codex_command.and_then(|command| glue(pair[0].trim_end(), text, command, false));
            option.label.push_str(glue.unwrap_or(" "));
            option.label.push_str(text);
        }
    }
}

pub(super) fn label_column(line: &str) -> Option<usize> {
    let marker = line.find(". ")?;
    Some(display_width(&line[..marker]) + 2)
}
