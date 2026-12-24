//! The question form of Agy.

use super::options::{join_wrapped, option_block};
use super::{Panel, is_bold_row};
use crate::model::{DocumentLimits, QuestionFocus};
use crate::reader::input::{ReaderLimits, clamp_utf8};
use crate::reader::raw::{RawQuestionForm, RawQuestionOption, RawQuestionState, RawQuestionTab};

pub(super) const HEADING: &str = "Question";
const OWN_ANSWER: &str = "Write-in...";

/// Agy repeats each question of an open form as a row `? …` above the heading.
/// Those rows belong to the form until it has an answer.
pub(super) fn form_start(panel: &Panel<'_>) -> usize {
    let rows = &panel.plain[..panel.heading];
    let Some(end) = rows.iter().rposition(|row| !row.is_empty()).map(|row| row + 1) else {
        return panel.heading;
    };
    let block = rows[..end].iter().rposition(String::is_empty).map_or(0, |row| row + 1);
    (block..end)
        .find(|&row| rows[row].starts_with("? "))
        .unwrap_or(panel.heading)
}

pub(super) fn read(panel: &Panel<'_>) -> RawQuestionState {
    parsed(panel).map_or_else(|| fallback(panel), RawQuestionState::Parsed)
}

fn parsed(panel: &Panel<'_>) -> Option<RawQuestionForm> {
    // The open text field has other keys: a digit there is text.
    if !panel.plain[panel.hint].trim_start().starts_with("↑/↓ Navigate") {
        return None;
    }
    let title_row = (panel.body..panel.hint).find(|&row| !panel.plain[row].is_empty())?;
    let (position, count, _) = numbered_title(&panel.plain[title_row])?;
    if !is_bold_row(&panel.terminal[title_row]) || position == 0 || position > count {
        return None;
    }
    let (first, mut rows) = option_block(panel, title_row)?;
    let title = join_wrapped(&panel.plain[title_row..first], panel.width);
    let (_, _, question) = numbered_title(title.trim_end())?;

    let own = rows.pop().filter(|option| option.label == OWN_ANSWER)?;
    let cursor_number = rows.iter().find(|option| option.cursor).map(|option| option.number);
    let is_multi_select = checkbox(&rows.first()?.label).is_some();
    let options = rows
        .iter()
        .map(|row| {
            let (is_checked, text) = match checkbox(&row.label) {
                Some(checked) if is_multi_select => checked,
                None if !is_multi_select => (false, row.label.as_str()),
                _ => return None,
            };
            let (label, description) = text
                .split_once(" — ")
                .or_else(|| text.split_once(" - "))
                .unwrap_or((text, ""));
            Some(RawQuestionOption {
                number: row.number,
                label: label.trim().to_owned(),
                description: description.trim().to_owned(),
                is_checked,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let tabs = if count > 1 {
        (1..=count)
            .map(|number| RawQuestionTab {
                title: format!("Question {number}"),
                is_answered: false,
            })
            .collect()
    } else {
        Vec::new()
    };
    Some(RawQuestionForm {
        active_tab: (count > 1).then_some(position - 1),
        tabs,
        question: question.to_owned(),
        options,
        other_option_number: Some(own.number),
        submit_option_number: None,
        is_multi_select,
        cursor_number,
        focus: if own.cursor {
            QuestionFocus::OwnAnswer
        } else {
            QuestionFocus::Choice
        },
        has_hidden_options: false,
        review: None,
    })
}

/// `Question 1/2: Which color?`
fn numbered_title(row: &str) -> Option<(usize, usize, &str)> {
    let (position, text) = row.strip_prefix("Question ")?.split_once(':')?;
    let (index, count) = position.split_once('/')?;
    let count: usize = count.parse().ok()?;
    (count <= DocumentLimits::MAX_QUESTION_TABS).then_some((index.parse().ok()?, count, text.trim()))
}

fn checkbox(label: &str) -> Option<(bool, &str)> {
    let checked = label.strip_prefix("[x] ").map(|text| (true, text));
    checked.or_else(|| label.strip_prefix("[ ] ").map(|text| (false, text)))
}

fn fallback(panel: &Panel<'_>) -> RawQuestionState {
    let mut raw_lines: Vec<String> = panel.plain[panel.body..panel.hint]
        .iter()
        .skip_while(|row| row.is_empty())
        .take(ReaderLimits::MAX_RESULT_LINES)
        .map(|row| clamp_utf8(row, ReaderLimits::MAX_TEXT_BYTES).to_owned())
        .collect();
    while raw_lines.last().is_some_and(String::is_empty) {
        raw_lines.pop();
    }
    if raw_lines.is_empty() {
        raw_lines.push("Open Terminal view to answer.".to_owned());
    }
    RawQuestionState::Fallback { raw_lines }
}
