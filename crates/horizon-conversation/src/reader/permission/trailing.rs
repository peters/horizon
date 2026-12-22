//! The form at the end of a line-format terminal.

use super::agy::{AgyForm, AgyFormContent, open_agy_form};
use super::extract_trailing_permission;
use crate::model::{AgentKind, PermissionPrompt, PermissionPromptKind};
use crate::reader::input::TerminalLine;
use crate::reader::raw::RawQuestionState;

#[derive(Default)]
pub(crate) struct TrailingForm {
    pub prompt: Option<(usize, PermissionPrompt)>,
    pub question: Option<(usize, RawQuestionState)>,
    /// First row of a form that surely has the keyboard. The rows from here on
    /// are not part of the conversation.
    pub proved_start: Option<usize>,
}

impl TrailingForm {
    pub fn read(kind: AgentKind, terminal: &[TerminalLine], plain: &[String]) -> Self {
        let form = (kind == AgentKind::Agy)
            .then(|| open_agy_form(terminal, plain))
            .flatten();
        match form {
            Some(AgyForm {
                start,
                content: AgyFormContent::Question(question),
            }) => Self {
                prompt: None,
                question: Some((start, question)),
                proved_start: Some(start),
            },
            Some(AgyForm {
                start,
                content: AgyFormContent::Prompt(prompt),
            }) => Self {
                prompt: Some((start, prompt)),
                question: None,
                proved_start: Some(start),
            },
            None => {
                let prompt = extract_trailing_permission(kind, terminal, plain);
                let proved_start = prompt
                    .as_ref()
                    .filter(|(_, prompt)| prompt.kind != PermissionPromptKind::Unknown)
                    .map(|(start, _)| *start);
                Self {
                    prompt,
                    question: None,
                    proved_start,
                }
            }
        }
    }

    pub const fn is_open(&self) -> bool {
        self.prompt.is_some() || self.question.is_some()
    }
}
