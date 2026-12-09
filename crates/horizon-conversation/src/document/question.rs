//! Conversion from reader [`RawQuestionState`] values into bounded model
//! [`Question`] blocks.

use crate::markdown::parse::truncate_utf8;
use crate::model::{DocumentLimits, Question, QuestionOption, QuestionReviewAnswer, QuestionTab};
use crate::reader::{RawQuestionForm, RawQuestionState};

/// Convert a reader question state into a bounded [`Question`].
#[must_use]
pub(crate) fn convert_question(state: &RawQuestionState) -> Question {
    match state {
        RawQuestionState::Parsed(form) => convert_parsed_form(form),
        RawQuestionState::Fallback { raw_lines } => convert_fallback(raw_lines),
    }
}

fn convert_parsed_form(form: &RawQuestionForm) -> Question {
    let title = clamp_text(&form.question);
    let options = form
        .options
        .iter()
        .take(DocumentLimits::MAX_QUESTION_OPTIONS)
        .map(|opt| {
            let description = if opt.description.is_empty() {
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
        prompt: None,
        options,
        multi_select: form.is_multi_select,
        tabs,
        active_tab,
        review,
        allow_free_text: form.other_option_number.is_some(),
    }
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

    let prompt = if prompt_buf.is_empty() { None } else { Some(prompt_buf) };

    Question {
        title: String::from("Question"),
        prompt,
        options: Vec::new(),
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
    }
}

fn clamp_text(text: &str) -> String {
    truncate_utf8(text, DocumentLimits::MAX_TEXT_BYTES).to_owned()
}
