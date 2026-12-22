//! The question or permission prompt that is open at the end of the screen.

use super::LineFormatBodyOutput;
use super::codex_question_form::CodexQuestionForm;
use crate::model::{AgentKind, PermissionPrompt, PermissionPromptKind};
use crate::reader::input::TerminalLine;
use crate::reader::permission::extract_trailing_permission;
use crate::reader::raw::{RawBlock, RawBlockContent, RawQuestionState, RawStatus};

pub(super) enum TailCard {
    None,
    Question(CodexQuestionForm),
    Permission((usize, PermissionPrompt)),
}

impl TailCard {
    /// Read the question form first: its numbered options also look like an
    /// unknown prompt.
    pub fn read(kind: AgentKind, terminal: &[TerminalLine], lines: &[String]) -> Self {
        if let Some(form) = CodexQuestionForm::read(kind, terminal, lines) {
            return Self::Question(form);
        }
        extract_trailing_permission(kind, terminal, lines).map_or(Self::None, Self::Permission)
    }

    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub const fn permission(&self) -> Option<&(usize, PermissionPrompt)> {
        match self {
            Self::Permission(permission) => Some(permission),
            Self::None | Self::Question(_) => None,
        }
    }

    /// First row of a card that the reader knows. An unknown prompt can be
    /// text of the reply.
    pub fn proved_start(&self) -> Option<usize> {
        match self {
            Self::Question(form) => Some(form.start),
            Self::Permission((start, prompt)) if prompt.kind != PermissionPromptKind::Unknown => Some(*start),
            Self::None | Self::Permission(_) => None,
        }
    }

    /// Put the card and the busy status in the document. Return the first
    /// row of the card.
    pub fn apply(self, body: &mut LineFormatBodyOutput, is_busy: bool, window_base: u64) -> Option<usize> {
        if is_busy
            && !body.ended_with_completed_marker
            && !matches!(
                body.doc.blocks.last().map(|block| &block.content),
                Some(RawBlockContent::Question(_))
            )
            && body.doc.has_conversation_form
            && body.doc.status.is_none()
        {
            body.doc.status = Some(RawStatus {
                symbol: "•".to_owned(),
                text: "Working…".to_owned(),
            });
        }
        match self {
            Self::None => None,
            Self::Question(CodexQuestionForm { start, form }) => {
                body.doc.has_conversation_form = true;
                body.doc.blocks.push(RawBlock {
                    id: window_base.saturating_add(start as u64),
                    content: RawBlockContent::Question(RawQuestionState::Parsed(form)),
                });
                Some(start)
            }
            Self::Permission((start, mut prompt)) => {
                let is_recognized = prompt.kind != PermissionPromptKind::Unknown;
                if is_recognized || body.doc.has_conversation_form {
                    if is_recognized {
                        body.doc.has_conversation_form = true;
                    } else if let Some(title) = body.prompt_title {
                        title.clone_into(&mut prompt.title);
                    }
                    body.doc.permission_prompt = Some(prompt);
                }
                Some(start)
            }
        }
    }
}
