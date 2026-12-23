//! Numbered options of an Agy form, and the rows that Agy wraps.

use super::{Panel, is_bold_row};
use crate::reader::permission::NumberedOption;
use crate::reader::wrap::str_display_width;

/// The text before the command in the label of an option that allows it again.
const COMMAND_QUOTE: &str = "commands that start with '";

/// The options from the first row `1.` directly below a bold title to the key
/// hints, and the row of the first option.
///
/// A label can contain rows that look like options. Each such row must continue
/// the count and exactly one row must have the cursor, else no digit is proved.
pub(super) fn option_block(panel: &Panel<'_>, from: usize) -> Option<(usize, Vec<NumberedOption>)> {
    let first = (from..panel.hint).find(|&row| {
        option_row(&panel.plain[row]).is_some_and(|(_, number, _)| number == 1)
            && (from..row)
                .rev()
                .find(|&above| !panel.plain[above].is_empty())
                .is_some_and(|above| is_bold_row(&panel.terminal[above]))
    })?;
    let mut options: Vec<NumberedOption> = Vec::new();
    let mut previous = "";
    for (line_idx, row) in panel.plain.iter().enumerate().take(panel.hint).skip(first) {
        if let Some((cursor, number, label)) = option_row(row) {
            if number != options.len() + 1 {
                return None;
            }
            options.push(NumberedOption {
                line_idx,
                number,
                cursor,
                label: label.to_owned(),
            });
        } else if !row.is_empty() {
            push_wrapped(&mut options.last_mut()?.label, previous, row, panel.width);
        }
        previous = row;
    }
    // A digit key selects an option, so the tenth option has no key.
    let has_one_cursor = options.iter().filter(|option| option.cursor).count() == 1;
    (has_one_cursor && (2..=9).contains(&options.len())).then_some((first, options))
}

fn option_row(row: &str) -> Option<(bool, usize, &str)> {
    let (cursor, rest) = row
        .strip_prefix("> ")
        .map(|rest| (true, rest))
        .or_else(|| row.strip_prefix("  ").map(|rest| (false, rest)))?;
    let (number, label) = rest.split_once(". ")?;
    let is_number = !number.is_empty() && number.len() <= 2 && number.bytes().all(|byte| byte.is_ascii_digit());
    (is_number && !label.trim().is_empty()).then_some((cursor, number.parse().ok()?, label.trim()))
}

/// Join a row to the text of the row above it. Agy breaks a row at a space or
/// after a hyphen, and a word that is longer than the row at any place. A lone
/// hyphen is a dash, but in a quoted command it starts an option such as `-v`
/// (CONV-180).
pub(super) fn push_wrapped(text: &mut String, previous: &str, row: &str, width: usize) {
    let is_dash = previous.ends_with(" -") || previous == "-";
    let in_command =
        text.contains(COMMAND_QUOTE) && row.trim_start().starts_with(|ch: char| ch.is_ascii_alphanumeric());
    let after_hyphen = previous.ends_with('-') && (!is_dash || in_command);
    let cut_word = !previous.trim_start().contains(' ') && str_display_width(previous) >= width;
    if !after_hyphen && !cut_word && !text.is_empty() {
        text.push(' ');
    }
    text.push_str(row.trim());
}

pub(super) fn join_wrapped(rows: &[String], width: usize) -> String {
    let mut text = String::new();
    let mut previous = "";
    for row in rows {
        push_wrapped(&mut text, previous, row, width);
        previous = row;
    }
    text
}
