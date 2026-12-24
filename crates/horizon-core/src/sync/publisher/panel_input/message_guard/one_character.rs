//! One character without paste marks and without the name of its question.
//!
//! It can be a key of a prompt, so it always goes to the agent. It can also be a complete message or the start of a
//! typed line, and then an Enter follows. The home keeps what a message would get at the moment of the character, and
//! the next Enter of the device gets that, because the screen can be older than the character. The refusal is not
//! recorded: a second Enter is a key that a person pressed.

use std::time::Instant;

use horizon_conversation::reader::input_field::AgentInputField;
use horizon_conversation::{AgentKind, ComposerError, QuestionCardForm, QuestionFocus};

use super::{OpenMessage, OwnAnswer, Part, Stage, verdict};
use crate::PanelAgentState;

const QUESTION_WAS_OPEN: &str = "a question was open; Enter was not sent, press Enter again to send it";
const PERMISSION_WAS_OPEN: &str = "a permission prompt was open; Enter was not sent, press Enter again to send it";
const MENU_WAS_OPEN: &str = "a menu was open; Enter was not sent, press Enter again to send it";
const AGENT_WAS_STARTING: &str = "the agent was starting; Enter was not sent, press Enter again to send it";
const OTHER_TEXT: &str = "the input field had other text; Enter was not sent, press Enter again to send it";

/// What the home keeps of `character`, which goes to an agent of `kind` in `state` with this input field.
pub(super) fn message(
    character: char,
    (kind, state): (AgentKind, PanelAgentState),
    field: &AgentInputField,
    now: Instant,
) -> OpenMessage {
    let alone = Stage::OneCharacter { ticked: None };
    let error = match verdict(Part::PlainText, (kind, state), field, None, now) {
        Ok(Some(answer)) => return OpenMessage::new(Stage::AwaitingEnter, Some(answer), now),
        Ok(None) => return OpenMessage::new(alone, None, now),
        Err(error) => error,
    };
    let message = match state {
        // `Queued` with text in the field gives another error, so it does not come here.
        PanelAgentState::QuestionOpen(question) if error == ComposerError::QuestionRequiresChoice => {
            let answer = Some(OwnAnswer {
                question,
                started_at: now,
            });
            if kind == AgentKind::Agy && question == QuestionCardForm::Fallback {
                // The open text field of Agy has no parsed form.
                return OpenMessage::new(Stage::AwaitingEnter, answer, now);
            }
            if question.free_text_digit().map(char::from) == Some(character) {
                OpenMessage::new(Stage::OwnAnswerKey, answer, now)
            } else if kind == AgentKind::Claude
                && matches!(question, QuestionCardForm::MultiSelect { .. })
                && character.is_alphabetic()
            {
                OpenMessage::new(Stage::LetterOnOption, answer, now)
            } else {
                let ticked = ticks(character, question).then_some(question);
                OpenMessage::new(Stage::OneCharacter { ticked }, None, now)
            }
        }
        _ => OpenMessage::new(alone, None, now),
    };
    OpenMessage {
        enter_refusal: Some(reason(&error)),
        ..message
    }
}

/// Whether the Enter directly after the character of `open` may go to an agent of `kind` in `state`.
pub(super) fn enter(
    open: &OpenMessage,
    (kind, state): (AgentKind, PanelAgentState),
    now: Instant,
) -> Result<(), &'static str> {
    if let Stage::OneCharacter { ticked: Some(question) } = open.stage
        && submits_ticks(question, kind, state)
    {
        return Ok(());
    }
    if let Some(refusal) = open.enter_refusal {
        return Err(refusal);
    }
    match verdict(Part::Enter, (kind, state), &AgentInputField::Unavailable, None, now) {
        Ok(_) => Ok(()),
        Err(error) => Err(reason(&error)),
    }
}

/// Whether `character` ticks an option of `question`.
fn ticks(character: char, question: QuestionCardForm) -> bool {
    let QuestionCardForm::MultiSelect { option_count, .. } = question else {
        return false;
    };
    (0..option_count).any(|option| question.option_digit(option).map(char::from) == Some(character))
}

/// Whether an Enter submits the ticks of `question`. On an option row Claude Code changes a tick instead.
fn submits_ticks(question: QuestionCardForm, kind: AgentKind, state: PanelAgentState) -> bool {
    let PanelAgentState::QuestionOpen(now_open) = state else {
        return false;
    };
    question.is_same_multi_select(now_open)
        && match now_open.focus() {
            QuestionFocus::Submit => true,
            QuestionFocus::Choice => kind == AgentKind::Agy,
            QuestionFocus::OwnAnswer => false,
        }
}

fn reason(error: &ComposerError) -> &'static str {
    match error {
        ComposerError::TerminalInputNotEmpty => OTHER_TEXT,
        ComposerError::AgentStarting => AGENT_WAS_STARTING,
        ComposerError::PermissionRequiresChoice | ComposerError::UnknownPromptRequiresTerminal => PERMISSION_WAS_OPEN,
        ComposerError::OverlayRequiresTerminal => MENU_WAS_OPEN,
        _ => QUESTION_WAS_OPEN,
    }
}
