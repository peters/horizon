//! The question or permission prompt that is open at the end of the screen.

use super::LineFormatBodyOutput;
use super::codex_question_form::CodexQuestionForm;
use super::codex_queue_form::CodexQueueForm;
use crate::model::{AgentKind, PermissionPrompt, PermissionPromptKind};
use crate::reader::input::TerminalLine;
use crate::reader::permission::{
    AgyForm, AgyFormContent, extract_trailing_permission, open_agy_form, terminal_question,
};
use crate::reader::raw::{RawBlock, RawBlockContent, RawQuestionState, RawStatus};

pub(crate) enum TailCard {
    None,
    Question {
        start: usize,
        question: RawQuestionState,
    },
    Permission {
        prompt: (usize, PermissionPrompt),
        /// The form surely has the keyboard, so its rows are not part of the
        /// conversation.
        is_proved: bool,
    },
}

impl TailCard {
    /// Read the question form first: its numbered options also look like an
    /// unknown prompt.
    pub fn read(kind: AgentKind, terminal: &[TerminalLine], lines: &[String]) -> Self {
        if let Some(CodexQuestionForm { start, form }) = CodexQuestionForm::read(kind, terminal, lines) {
            return Self::Question {
                start,
                question: RawQuestionState::Parsed(form),
            };
        }
        if kind == AgentKind::Codex
            && let Some(CodexQueueForm { start, rows, form }) = CodexQueueForm::read(terminal, lines)
        {
            return match form {
                Some(form) => Self::Question {
                    start,
                    question: RawQuestionState::Parsed(form),
                },
                None => Self::Permission {
                    prompt: (start, terminal_question(&lines[rows])),
                    is_proved: true,
                },
            };
        }
        if kind == AgentKind::Agy
            && let Some(AgyForm { start, content }) = open_agy_form(terminal, lines)
        {
            return match content {
                AgyFormContent::Question(question) => Self::Question { start, question },
                AgyFormContent::Prompt(prompt) => Self::Permission {
                    prompt: (start, prompt),
                    is_proved: true,
                },
            };
        }
        extract_trailing_permission(kind, terminal, lines).map_or(Self::None, |prompt| Self::Permission {
            is_proved: prompt.1.kind != PermissionPromptKind::Unknown,
            prompt,
        })
    }

    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub const fn permission(&self) -> Option<&(usize, PermissionPrompt)> {
        match self {
            Self::Permission { prompt, .. } => Some(prompt),
            Self::None | Self::Question { .. } => None,
        }
    }

    /// First row of a card that the reader knows. An unknown prompt can be
    /// text of the reply.
    pub const fn proved_start(&self) -> Option<usize> {
        match self {
            Self::Question { start, .. }
            | Self::Permission {
                prompt: (start, _),
                is_proved: true,
            } => Some(*start),
            Self::None | Self::Permission { .. } => None,
        }
    }

    /// Put the card and the busy status in the document. Return the first
    /// row of the card.
    pub(super) fn apply(self, body: &mut LineFormatBodyOutput, is_busy: bool, window_base: u64) -> Option<usize> {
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
            Self::Question { start, question } => {
                body.doc.has_conversation_form = true;
                body.doc.blocks.push(RawBlock {
                    id: window_base.saturating_add(start as u64),
                    content: RawBlockContent::Question(question),
                });
                Some(start)
            }
            Self::Permission {
                prompt: (start, mut prompt),
                ..
            } => {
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
