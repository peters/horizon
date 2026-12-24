//! Conversion from reader [`RawQuestionState`] values into bounded model
//! [`Question`] blocks.

use crate::markdown::parse::truncate_utf8;
use crate::model::{DocumentLimits, Question, QuestionFocus, QuestionOption, QuestionReviewAnswer, QuestionTab};
use crate::reader::{RawQuestionForm, RawQuestionState, is_review_options};

/// Convert a reader question state into a bounded [`Question`].
#[must_use]
pub(crate) fn convert_question(state: &RawQuestionState) -> Question {
    match state {
        RawQuestionState::Queued {
            questions,
            seconds_left,
        } => convert_queued(questions, *seconds_left),
        RawQuestionState::Parsed(form) => convert_parsed_form(form),
        RawQuestionState::Fallback { raw_lines } => convert_fallback(raw_lines),
    }
}

/// Text of a card when the terminal shows a question without readable rows.
const UNREADABLE_PROMPT: &str = "Open Terminal view to answer.";
/// Text of a card when the panel of the program has no place for all choices.
const HIDDEN_OPTIONS_PROMPT: &str = "More choices are in Terminal view.";
const QUEUED_TITLE: &str = "The agent asks ";

fn question_unit(count: usize) -> &'static str {
    if count == 1 { "question" } else { "questions" }
}

impl Question {
    /// Whether the program has choices that are not in `options`. The prompt carries this, so a received document has
    /// it too.
    #[must_use]
    pub fn has_hidden_options(&self) -> bool {
        self.prompt.as_deref() == Some(HIDDEN_OPTIONS_PROMPT)
    }

    /// Check the reserved shape on both local and received documents. A
    /// title alone must never turn a fallback into an actionable card.
    pub(crate) fn is_queued(&self) -> bool {
        let count = self.tabs.len();
        (1..=DocumentLimits::MAX_QUESTION_TABS).contains(&count)
            && self.options.is_empty()
            && self.active_tab.is_none()
            && self.review.is_empty()
            && !self.multi_select
            && !self.allow_free_text
            && self
                .tabs
                .iter()
                .all(|tab| !tab.answered && !tab.title.trim().is_empty())
            && self.prompt.as_deref().is_none_or(|prompt| {
                prompt.strip_suffix("s remaining").is_some_and(|n| {
                    n.bytes().all(|b| b.is_ascii_digit())
                        && (n.len() == 1 || !n.starts_with('0'))
                        && n.parse::<u16>().is_ok()
                })
            })
            && self
                .title
                .strip_prefix(QUEUED_TITLE)
                .and_then(|s| s.split_once(' '))
                .is_some_and(|(n, unit)| {
                    n.starts_with(|c: char| matches!(c, '1'..='9'))
                        && n.parse::<usize>() == Ok(count)
                        && unit == question_unit(count)
                })
    }
}

// conversation-v1 already carries an ordered list of unanswered questions.
// No choice, review or active tab is available until Codex opens the form.
fn convert_queued(questions: &[String], seconds_left: Option<u16>) -> Question {
    let tabs: Vec<_> = questions
        .iter()
        .take(DocumentLimits::MAX_QUESTION_TABS)
        .map(|question| QuestionTab {
            title: clamp_text(question),
            answered: false,
        })
        .collect();
    let count = tabs.len();
    let unit = question_unit(count);
    Question {
        title: format!("{QUEUED_TITLE}{count} {unit}"),
        prompt: seconds_left.map(|s| format!("{s}s remaining")),
        options: Vec::new(),
        multi_select: false,
        tabs,
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

fn convert_parsed_form(form: &RawQuestionForm) -> Question {
    let title = clamp_text(&form.question);
    let options = form
        .options
        .iter()
        .take(DocumentLimits::MAX_QUESTION_OPTIONS)
        .map(|opt| {
            // The confirmed review rows already show these answers.
            let description = if opt.description.is_empty() || form.review.is_some() {
                None
            } else {
                Some(clamp_text(&opt.description))
            };
            let selected = if form.is_multi_select {
                opt.is_checked
            } else {
                form.cursor_number == Some(opt.number)
            };
            QuestionOption {
                label: clamp_text(&opt.label),
                description,
                selected,
            }
        })
        .collect();

    let tabs: Vec<QuestionTab> = if !form.tabs.is_empty() {
        form.tabs
            .iter()
            .take(DocumentLimits::MAX_QUESTION_TABS)
            .map(|tab| QuestionTab {
                title: clamp_text(&tab.title),
                answered: tab.is_answered,
            })
            .collect()
    } else if let Some(review) = &form.review {
        review
            .tabs
            .iter()
            .take(DocumentLimits::MAX_QUESTION_TABS)
            .map(|tab_title| QuestionTab {
                title: clamp_text(tab_title),
                answered: true,
            })
            .collect()
    } else {
        Vec::new()
    };

    let review = form.review.as_ref().map_or_else(Vec::new, |rev| {
        rev.answers
            .iter()
            .take(DocumentLimits::MAX_QUESTION_REVIEW_ANSWERS)
            .map(|ans| QuestionReviewAnswer {
                question: clamp_text(&ans.question),
                answer: clamp_text(&ans.value),
            })
            .collect()
    });

    let active_tab = form.active_tab.filter(|&idx| {
        if form.review.is_some() {
            idx == tabs.len()
        } else {
            idx < tabs.len()
        }
    });

    Question {
        title,
        prompt: form.has_hidden_options.then(|| HIDDEN_OPTIONS_PROMPT.to_owned()),
        options,
        multi_select: form.is_multi_select,
        tabs,
        active_tab,
        review,
        allow_free_text: form.other_option_number.is_some(),
        focus: form.focus,
        cursor: form
            .cursor_number
            .filter(|_| !is_review(form))
            .and_then(|number| form.options.iter().position(|option| option.number == number)),
    }
}

/// The form that asks to submit the given answers. Its `review` is absent when the reader cannot prove the answer rows.
fn is_review(form: &RawQuestionForm) -> bool {
    form.review.is_some()
        || matches!(form.options.as_slice(), [submit, cancel] if is_review_options(&submit.label, &cancel.label))
}

fn convert_fallback(raw_lines: &[String]) -> Question {
    let mut prompt_buf = String::new();
    for line in raw_lines {
        let trimmed = line.trim_end();
        if prompt_buf.is_empty() && trimmed.is_empty() {
            continue;
        }
        if !prompt_buf.is_empty() {
            if prompt_buf.len() >= DocumentLimits::MAX_TEXT_BYTES {
                break;
            }
            prompt_buf.push('\n');
        }
        let remaining = DocumentLimits::MAX_TEXT_BYTES.saturating_sub(prompt_buf.len());
        prompt_buf.push_str(truncate_utf8(trimmed, remaining));
    }
    while prompt_buf.ends_with('\n') {
        prompt_buf.pop();
    }

    if prompt_buf.is_empty() {
        prompt_buf.push_str(UNREADABLE_PROMPT);
    }

    Question {
        title: String::from("Question"),
        prompt: Some(prompt_buf),
        options: Vec::new(),
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

fn clamp_text(text: &str) -> String {
    truncate_utf8(text, DocumentLimits::MAX_TEXT_BYTES).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_without_readable_rows_says_what_to_do() {
        for raw_lines in [Vec::new(), vec![String::new(), "   ".to_owned()]] {
            let question = convert_question(&RawQuestionState::Fallback { raw_lines });
            assert_eq!(question.prompt.as_deref(), Some(UNREADABLE_PROMPT));
            assert!(question.options.is_empty());
        }
        let read = convert_question(&RawQuestionState::Fallback {
            raw_lines: vec![String::new(), "Which door?".to_owned()],
        });
        assert_eq!(read.prompt.as_deref(), Some("Which door?"));
    }
}
