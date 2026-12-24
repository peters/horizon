//! The open question form of Codex, read as a question card (CONV-119).
//!
//! The form is the last thing on the screen. A digit sends an answer, so the
//! reader returns a card only when every row has its known place and style.
//! Any other form stays in the read-only fallback card.

use super::unknown_prompt::{QuestionHeader, question_header};
use crate::model::{AgentKind, DocumentLimits, QuestionFocus};
use crate::reader::input::{CellAttributes, TerminalLine, is_chromatic_color};
use crate::reader::raw::{RawQuestionForm, RawQuestionOption, RawQuestionTab};

/// The digits `1` to `9` are the only keys that select an option.
pub(super) const MAX_OPTIONS: usize = 9;
/// A narrow panel wraps the options over many rows.
pub(super) const MAX_FORM_ROWS: usize = 120;
/// Two cells before the text and one free row above and below it.
const INDENT: &str = "  ";
pub(super) const OPTION_TEXT_INDENT: &str = "       ";
/// Codex adds this option to each question. Its description names a key of
/// the terminal that a card does not have.
const NONE_LABEL: &str = "None of the above";
const NONE_DESCRIPTION: &str = "Optionally, add details in notes (tab)";

pub(super) struct CodexQuestionForm {
    /// Row of the header, the first row of the form.
    pub start: usize,
    pub form: RawQuestionForm,
}

impl CodexQuestionForm {
    pub fn read(kind: AgentKind, terminal: &[TerminalLine], lines: &[String]) -> Option<Self> {
        if kind != AgentKind::Codex {
            return None;
        }
        let end = lines.iter().rposition(|line| !line.trim().is_empty())? + 1;
        let first = end.saturating_sub(MAX_FORM_ROWS);
        let start = (first..end)
            .rev()
            .take_while(|&row| !super::unknown_prompt::is_message_marker(&lines[row]))
            .find(|&row| question_header(&lines[row]).is_some())?;
        let header = question_header(&lines[start])?;
        if !has_style(terminal.get(start)?, |attributes| {
            attributes.contains(CellAttributes::DIM)
        }) {
            return None;
        }

        let mut parts = lines[start + 1..end].split(|line| line.trim().is_empty());
        let (question, options, footer) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let options_start = start + 1 + question.len() + 1;
        let is_unanswered = terminal[start + 1].runs.iter().any(|run| is_chromatic_color(run.fg));
        let question = join_rows(question.iter().map(|row| row.strip_prefix(INDENT)))?;
        let (options, cursor) = read_options(&terminal[options_start..], options)?;
        if !is_answer_footer(footer, options.len()) {
            return None;
        }
        Some(Self {
            start,
            form: RawQuestionForm {
                tabs: tabs(&header, is_unanswered)?,
                active_tab: (header.total > 1).then_some(header.index - 1),
                question,
                options,
                other_option_number: None,
                submit_option_number: None,
                is_multi_select: false,
                cursor_number: Some(cursor),
                focus: QuestionFocus::Choice,
                has_hidden_options: false,
                review: None,
            },
        })
    }
}

/// The header gives the place and the number of unanswered questions. Codex
/// goes to the next question after an answer, so the answered ones are taken
/// from the front. The color of the question tells the state of the open one.
fn tabs(header: &QuestionHeader, is_unanswered: bool) -> Option<Vec<RawQuestionTab>> {
    let QuestionHeader {
        index,
        total,
        unanswered,
    } = *header;
    if index == 0 || index > total || unanswered > total || total > DocumentLimits::MAX_QUESTION_TABS {
        return None;
    }
    if total == 1 {
        return Some(Vec::new());
    }
    let mut answered = (total - unanswered).saturating_sub(usize::from(!is_unanswered));
    Some(
        (1..=total)
            .map(|number| {
                let is_answered = if number == index {
                    !is_unanswered
                } else {
                    let is_answered = answered > 0;
                    answered = answered.saturating_sub(1);
                    is_answered
                };
                RawQuestionTab {
                    title: format!("Question {number}"),
                    is_answered,
                }
            })
            .collect(),
    )
}

/// Read the rows of all options and the number of the option at the cursor.
fn read_options(terminal: &[TerminalLine], rows: &[String]) -> Option<(Vec<RawQuestionOption>, usize)> {
    let mut found: Vec<OptionRows> = Vec::new();
    for (line, row) in terminal.iter().zip(rows) {
        let number = found.len() + 1;
        if let Some((has_cursor, at)) = option_start(row, number) {
            found.push(OptionRows::new(has_cursor));
            found.last_mut()?.push(line, row, at)?;
        } else if row.starts_with(OPTION_TEXT_INDENT) {
            found.last_mut()?.push(line, row, OPTION_TEXT_INDENT.len())?;
        } else {
            return None;
        }
    }
    if found.len() < 2 || found.len() > MAX_OPTIONS || found.iter().filter(|rows| rows.has_cursor).count() != 1 {
        return None;
    }
    let cursor = found.iter().position(|rows| rows.has_cursor)? + 1;
    let options = found
        .into_iter()
        .enumerate()
        .map(|(index, rows)| rows.finish(index + 1))
        .collect::<Option<Vec<_>>>()?;
    Some((options, cursor))
}

/// `  › 1. label` at the cursor and `    1. label` elsewhere. Return whether
/// the cursor is there and the place of the label.
pub(super) fn option_start(row: &str, number: usize) -> Option<(bool, usize)> {
    let (has_cursor, rest) = if let Some(rest) = row.strip_prefix("  \u{203a} ") {
        (true, rest)
    } else {
        (false, row.strip_prefix("    ")?)
    };
    let label = rest.strip_prefix(&number.to_string())?.strip_prefix(". ")?;
    Some((has_cursor, row.len() - label.len()))
}

struct OptionRows {
    has_cursor: bool,
    label: Vec<String>,
    description: Vec<String>,
}

impl OptionRows {
    const fn new(has_cursor: bool) -> Self {
        Self {
            has_cursor,
            label: Vec::new(),
            description: Vec::new(),
        }
    }

    /// The label and its description are two columns. The description is dim,
    /// or not bold on the row of the cursor.
    fn push(&mut self, line: &TerminalLine, row: &str, from: usize) -> Option<()> {
        let split = line
            .runs
            .iter()
            .filter(|run| run.end > from && run.start < row.len())
            .find(|run| {
                if self.has_cursor {
                    !run.attributes.contains(CellAttributes::BOLD)
                } else {
                    run.attributes.contains(CellAttributes::DIM)
                }
            })
            .map_or(row.len(), |run| run.start.max(from));
        for (text, column) in [
            (row.get(from..split)?, &mut self.label),
            (row.get(split..)?, &mut self.description),
        ] {
            let text = text.trim();
            // Two columns in one style give no proof of the label.
            if text.contains("  ") {
                return None;
            }
            if !text.is_empty() {
                column.push(text.to_owned());
            }
        }
        Some(())
    }

    fn finish(self, number: usize) -> Option<RawQuestionOption> {
        let label = join_rows(self.label.iter().map(|text| Some(text.as_str())))?;
        let mut description = join_rows(self.description.iter().map(|text| Some(text.as_str()))).unwrap_or_default();
        if label == NONE_LABEL && description == NONE_DESCRIPTION {
            description.clear();
        }
        Some(RawQuestionOption {
            number,
            label,
            description,
            is_checked: false,
        })
    }
}

/// Join wrapped rows. A narrow column can also break between a word and its
/// punctuation.
pub(super) fn join_rows<'a>(rows: impl Iterator<Item = Option<&'a str>>) -> Option<String> {
    let mut text = String::new();
    for row in rows {
        let row = row?.trim();
        if !text.is_empty() && !row.starts_with([',', '.', ';', ':', '!', '?', ')']) {
            text.push(' ');
        }
        text.push_str(row);
    }
    (!text.is_empty()).then_some(text)
}

/// The key hints of a form that takes a digit as the answer. An open notes
/// field has another first hint. `option 1/5` counts the options, also the
/// ones that a short panel does not show.
fn is_answer_footer(rows: &[String], options: usize) -> bool {
    let mut has_notes = false;
    let mut has_submit = false;
    let is_known = rows
        .iter()
        .flat_map(|row| row.trim().split(" | "))
        .all(|hint| match hint {
            "tab to add notes" => {
                has_notes = true;
                true
            }
            "enter to submit answer" | "enter to submit all" => {
                has_submit = true;
                true
            }
            "\u{2190}/\u{2192} to navigate questions" | "esc to interrupt" => true,
            _ => hint
                .strip_prefix("option ")
                .and_then(|place| place.split_once('/'))
                .is_some_and(|(_, count)| count.parse() == Ok(options)),
        });
    is_known && has_notes && has_submit
}

/// Whether each visible cell of the row has the style.
fn has_style(line: &TerminalLine, is_style: impl Fn(CellAttributes) -> bool) -> bool {
    let mut runs = line
        .runs
        .iter()
        .filter(|run| {
            line.text
                .get(run.start..run.end)
                .is_some_and(|text| !text.trim().is_empty())
        })
        .peekable();
    runs.peek().is_some() && runs.all(|run| is_style(run.attributes))
}
