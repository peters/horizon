//! The rows of an open Claude Code question form: the rule above it, its choices, the row that counts the choices
//! without a place on the screen, and the key hints at its end.

use super::question::{is_box_char, parse_option};
use crate::reader::common::{is_border, trim_spaces};
use crate::reader::input::{ReaderLimits, push_bounded};

/// A panel of 40 columns breaks the longest key hints over two rows.
const MAX_FOOTER_ROWS: usize = 3;
const FOOTER_STARTS: [&str; 4] = ["↑/↓ to ", "←/→ to ", "enter to ", "space to "];

/// The key hints at the end of a form, in lower case and on one line.
pub(super) struct FormFooter {
    pub(super) start: usize,
    pub(super) text: String,
}

impl FormFooter {
    /// Read the footer that ends at `last`, the last row with text. A row that is not the end of broken key hints is
    /// a footer of one row.
    pub(super) fn read(lines: &[String], last: usize) -> Self {
        let mut text = String::new();
        for start in (0..=last).rev().take(MAX_FOOTER_ROWS) {
            let row = trim_spaces(&lines[start]).to_lowercase();
            if row.is_empty() {
                break;
            }
            text = if text.is_empty() { row } else { format!("{row} {text}") };
            if text.ends_with("esc to cancel") && FOOTER_STARTS.iter().any(|hint| text.starts_with(hint)) {
                return Self { start, text };
            }
        }
        Self {
            start: last,
            text: lines[last].to_lowercase(),
        }
    }

    /// Whether the keys are those of a question. A permission prompt does not have these hints, so text in its
    /// command cannot make it a question.
    pub(super) fn has_question_keys(&self) -> bool {
        self.text.ends_with("esc to cancel")
            && ["enter to select", "enter to submit", "space to toggle"]
                .iter()
                .any(|hint| self.text.contains(hint))
    }
}

/// The rule above the open form with its cursor at `cursor`.
///
/// Claude Code draws this rule from the first column and indents its reply and the text of a command. Thus a list, a
/// table or a rule in the reply is never below it. A rule directly above a numbered row is in the form.
pub(super) fn rule_above_form(lines: &[String], cursor: usize, is_choice: impl Fn(&str) -> bool) -> Option<usize> {
    (0..cursor).rev().find(|&row| {
        lines[row].starts_with('─')
            && is_border(&lines[row])
            && lines[row + 1..=cursor]
                .iter()
                .find(|line| !line.is_empty())
                .is_some_and(|line| !is_choice(line))
    })
}

/// Whether `line` counts the choices that have no place on the screen: `+2 more options`, or
/// `↑ 3 more lines · +1 more option` when rows above the choices have no place either.
fn is_more_choices_row(line: &str) -> bool {
    let hint = trim_spaces(line);
    if line.len() - line.trim_start_matches(' ').len() > 2 {
        return false;
    }
    let choices = match hint.split_once(" · ") {
        Some((above, choices)) if above.strip_prefix("↑ ").is_some_and(|rows| counts(rows, "more line")) => choices,
        Some(_) => return false,
        None => hint,
    };
    choices
        .strip_prefix('+')
        .is_some_and(|rest| counts(rest, "more option"))
}

/// Whether `text` is a number and `unit`, in the singular or the plural.
fn counts(text: &str, unit: &str) -> bool {
    text.split_once(' ').is_some_and(|(number, rest)| {
        !number.is_empty()
            && number.bytes().all(|digit| digit.is_ascii_digit())
            && rest.strip_prefix(unit).is_some_and(|end| matches!(end, "" | "s"))
    })
}

pub(super) struct RawOptRow {
    pub(super) num: usize,
    pub(super) cursor: bool,
    pub(super) has_box: bool,
    pub(super) checked: bool,
    pub(super) label: String,
    pub(super) desc: String,
}

pub(super) struct FormRows {
    pub(super) options: Vec<RawOptRow>,
    /// The number and the cursor of the `Submit` or `Next` row.
    pub(super) submit: Option<(usize, bool)>,
    pub(super) is_shortened: bool,
}

/// The rows between the question and the key row. `None` when a row has no place in a form.
pub(super) fn read_form_rows(lines: &[String]) -> Option<FormRows> {
    let mut raw: Vec<RawOptRow> = Vec::new();
    let mut submit: Option<(usize, bool)> = None;
    let mut is_shortened = false;
    for line in lines {
        let trimmed = trim_spaces(line);
        if trimmed.is_empty() {
            continue;
        }
        if is_border(line) {
            break;
        }
        if is_shortened {
            return None;
        }
        let bare = trimmed.trim_start_matches(['❯', ' ']);
        if (bare == "Submit" || bare == "Next") && submit.is_none() && !raw.is_empty() {
            submit = Some((raw.len() + 1, trimmed.starts_with('❯')));
        } else if !raw.is_empty() && is_more_choices_row(line) {
            is_shortened = true;
        } else if let Some(opt) = parse_option(line) {
            if opt.num != raw.first().map_or(opt.num, |first| first.num + raw.len())
                || !(1..=9).contains(&opt.num)
                || raw.len() >= ReaderLimits::MAX_QUESTION_OPTIONS
                || opt.label.is_empty()
            {
                return None;
            }
            raw.push(RawOptRow {
                num: opt.num,
                cursor: opt.cursor,
                has_box: opt.has_box,
                checked: opt.checked,
                label: opt.label,
                desc: String::new(),
            });
        } else if let Some(last) = raw.last_mut()
            && line.starts_with("  ")
            && !trimmed.starts_with('❯')
            && !trimmed.chars().next().is_some_and(is_box_char)
        {
            push_bounded(&mut last.desc, trimmed, " ", ReaderLimits::MAX_TEXT_BYTES);
        } else {
            return None;
        }
    }
    Some(FormRows {
        options: raw,
        submit,
        is_shortened,
    })
}
