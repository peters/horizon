//! The open form of the waiting Codex questions, read as a question card
//! (CONV-128).
//!
//! A digit answers the question at once, so the reader returns a card only
//! when each row has its known place and style. A form that surely has the
//! keyboard, but with other rows, opens the terminal.

use super::codex_question_form::{MAX_FORM_ROWS, MAX_OPTIONS, OPTION_TEXT_INDENT, join_rows, option_start};
use super::codex_queue::{QUEUE_MARKER, decimal, open_group_start};
use super::codex_tool_rows::is_program_bold;
use crate::model::{DocumentLimits, QuestionFocus};
use crate::reader::input::{CellAttributes, TerminalLine, is_chromatic_color};
use crate::reader::raw::{RawQuestionForm, RawQuestionOption, RawQuestionTab};

const INDENT: &str = "  ";
/// Codex adds this row for the person's own answer to each question.
const OWN_ANSWER_LABEL: &str = "Other";
/// Codex writes the label and the description of an option in one style.
const DESCRIPTION_SEPARATOR: &str = " — ";

pub(super) struct CodexQueueForm {
    /// First row of the question group, above its previews.
    pub start: usize,
    /// Rows of the form below the queue marker, with the key hints.
    pub rows: std::ops::Range<usize>,
    /// `None` when the form is open, but its rows do not prove the answers.
    pub form: Option<RawQuestionForm>,
}

impl CodexQueueForm {
    pub fn read(terminal: &[TerminalLine], lines: &[String]) -> Option<Self> {
        let end = lines.iter().rposition(|line| !line.is_empty())? + 1;
        let first = end.saturating_sub(MAX_FORM_ROWS);
        let marker = first + lines[first..end].iter().rposition(|line| line == QUEUE_MARKER)?;
        let footer = marker + lines[marker..end].iter().rposition(String::is_empty)? + 1;
        let is_indented = |row: &String| row.is_empty() || row.starts_with(INDENT);
        // Codex 0.179 leaves one free row below the marker. The keys of the
        // older form with two free rows are not verified.
        if !lines[marker + 1].is_empty()
            || !lines[marker + 1..end].iter().all(is_indented)
            || !has_key_hints(&terminal[footer..end], &lines[footer..end])
        {
            return None;
        }
        let position = lines[marker + 2]
            .strip_prefix(INDENT)
            .and_then(|row| row.split_once(" of "))
            .and_then(|(number, count)| Some((usize::from(decimal(number)?), usize::from(decimal(count)?))));
        let (number, count) = position.unwrap_or((1, 1));
        let question = marker + 2 + usize::from(position.is_some());
        let question_end = question + lines[question..footer].iter().position(String::is_empty)?;
        if number == 0
            || number > count
            || count > DocumentLimits::MAX_QUESTION_TABS
            || question == question_end
            || !terminal[question..question_end].iter().all(is_question_row)
        {
            return None;
        }

        let options = question_end + 1..footer - 1;
        Some(Self {
            start: open_group_start(terminal, lines, marker, &lines[question..question_end], (number, count)),
            rows: marker + 2..end,
            form: read_options(terminal.get(options.clone())?, lines.get(options)?).and_then(|options| {
                let own_answer = options.choices.len() + 1;
                Some(RawQuestionForm {
                    // The other questions have no names here, and no key of the
                    // card goes to them. The label only gives the place.
                    tabs: (count > 1)
                        .then(|| RawQuestionTab {
                            title: format!("Question {number} of {count}"),
                            is_answered: false,
                        })
                        .into_iter()
                        .collect(),
                    active_tab: None,
                    question: join_rows(lines[question..question_end].iter().map(|row| row.strip_prefix(INDENT)))?,
                    focus: if options.cursor == own_answer {
                        QuestionFocus::OwnAnswer
                    } else {
                        QuestionFocus::Choice
                    },
                    cursor_number: (options.cursor != own_answer).then_some(options.cursor),
                    options: options.choices,
                    // A paste adds to text that is already in the row.
                    other_option_number: options.is_own_answer_empty.then_some(own_answer),
                    submit_option_number: None,
                    is_multi_select: false,
                    has_hidden_options: false,
                    review: None,
                })
            }),
        })
    }
}

struct Options {
    choices: Vec<RawQuestionOption>,
    cursor: usize,
    is_own_answer_empty: bool,
}

/// Read the choices and the row for the person's own answer, which is last.
fn read_options(terminal: &[TerminalLine], lines: &[String]) -> Option<Options> {
    let mut starts = Vec::new();
    for (index, row) in lines.iter().enumerate() {
        if let Some((has_cursor, at)) = option_start(row, starts.len() + 1) {
            starts.push((index, has_cursor, at));
        } else if starts.is_empty() || !(row.is_empty() || row.starts_with(OPTION_TEXT_INDENT)) {
            return None;
        }
    }
    let (&(own_row, own_has_cursor, own_at), choices) = starts.split_last()?;
    if choices.is_empty() || starts.len() > MAX_OPTIONS || starts.iter().filter(|start| start.1).count() != 1 {
        return None;
    }
    let is_own_answer_empty = own_row + 1 == lines.len()
        && lines[own_row].get(own_at..) == Some(OWN_ANSWER_LABEL)
        && (!own_has_cursor || is_placeholder(&terminal[own_row], own_at));
    // Typed text can look like a choice. Only the colored number of the text
    // field proves that it is the person's own answer.
    let is_own_answer_open = own_has_cursor && is_text_field(&terminal[own_row], own_at);
    if !is_own_answer_empty && !is_own_answer_open {
        return None;
    }

    let ends = starts.iter().skip(1).map(|start| start.0);
    let choices = choices
        .iter()
        .zip(ends)
        .enumerate()
        .map(|(index, (&(row, _, at), end))| {
            let wrapped = lines[row + 1..end]
                .iter()
                .map(|line| line.strip_prefix(OPTION_TEXT_INDENT));
            let text = join_rows(std::iter::once(lines[row].get(at..)).chain(wrapped))?;
            let (label, description) = text.split_once(DESCRIPTION_SEPARATOR).unwrap_or((&text, ""));
            Some(RawQuestionOption {
                number: index + 1,
                label: label.to_owned(),
                description: description.to_owned(),
                is_checked: false,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Options {
        choices,
        cursor: starts.iter().position(|start| start.1)? + 1,
        is_own_answer_empty,
    })
}

/// Codex writes the question in one color.
fn is_question_row(line: &TerminalLine) -> bool {
    let end = line.text.trim_end().len();
    let mut covered = INDENT.len();
    for run in line.runs.iter().filter(|run| run.end > INDENT.len() && run.start < end) {
        if run.start > covered || run.link_uri.is_some() || !is_chromatic_color(run.fg) {
            return false;
        }
        covered = run.end;
    }
    covered >= end && end > INDENT.len()
}

fn is_text_field(line: &TerminalLine, at: usize) -> bool {
    line.runs.iter().any(|run| {
        run.start <= INDENT.len()
            && run.end >= at - 1
            && run.attributes.contains(CellAttributes::BOLD)
            && is_chromatic_color(run.fg)
    })
}

fn is_placeholder(line: &TerminalLine, at: usize) -> bool {
    is_text_field(line, at)
        && line
            .runs
            .iter()
            .any(|run| run.start <= at && run.end > at && run.attributes.contains(CellAttributes::DIM))
}

/// The key hints are the last rows. A narrow panel wraps them.
fn has_key_hints(terminal: &[TerminalLine], lines: &[String]) -> bool {
    let hints = lines
        .iter()
        .flat_map(|row| row.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    let Some(previous) = hints
        .strip_prefix("enter submit ^] skip shift+→ ")
        .map(|keys| keys.strip_suffix(" shift+← next question").unwrap_or(keys))
    else {
        return false;
    };
    matches!(previous, "main prompt" | "prev question")
        && terminal
            .first()
            .is_some_and(|line| is_program_bold(line, INDENT.len(), INDENT.len() + "enter".len()))
}
