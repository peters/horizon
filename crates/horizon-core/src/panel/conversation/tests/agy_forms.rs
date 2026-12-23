//! Keys that answer a form of Agy 1.6.2, replayed against its recorded
//! screens. Each expected key was first tried in the real program.

use horizon_conversation::{
    AgentKind, ComposerAction, ComposerDraft, ComposerError, ForwardedKey, QuestionCardForm, QuestionFocus,
};

use super::composer_replay::{replay_submit, sample_draft, state_from_screen};
use crate::panel::conversation::composer::{ComposerWriteOutcome, PanelAgentState, plan_composer_action};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../horizon-conversation/tests/fixtures/agy-1-6-2-",
            $name,
            ".txt"
        ))
    };
}

fn agy(screen: &str) -> PanelAgentState {
    state_from_screen(AgentKind::Agy, screen)
}

fn plan(action: &ComposerAction, screen: &str) -> ComposerWriteOutcome {
    plan_composer_action(action, AgentKind::Agy, agy(screen), true)
}

fn bytes(action: &ComposerAction, screen: &str) -> Vec<u8> {
    match plan(action, screen) {
        ComposerWriteOutcome::Write(plan) => plan.initial,
        other => panic!("expected a write for {action:?}, got {other:?}"),
    }
}

/// Send `text` with `screen` open. The Enter is due when `later` is open.
fn send(text: &str, screen: &str, later: &str) -> (Vec<Vec<u8>>, ComposerDraft, Option<ComposerError>) {
    replay_submit(AgentKind::Agy, agy(screen), agy(later), sample_draft(text, false), true)
}

#[test]
fn an_option_of_a_question_sends_its_own_number() {
    for (screen, count) in [
        (screen!("question"), 3),
        (screen!("question-long"), 3),
        (screen!("two-questions"), 2),
        (screen!("multi-select"), 3),
    ] {
        for option in 0..count {
            let digit = b'1' + u8::try_from(option).expect("few options");
            assert_eq!(bytes(&ComposerAction::AnswerQuestion { option }, screen), [digit]);
        }
        let own_answer_row = ComposerAction::AnswerQuestion { option: count };
        assert!(
            !matches!(plan(&own_answer_row, screen), ComposerWriteOutcome::Write(_)),
            "the write-in row is not an option"
        );
    }
}

#[test]
fn submit_and_skip_use_the_keys_of_the_open_question() {
    assert_eq!(bytes(&ComposerAction::SubmitQuestion, screen!("multi-select")), b"\r");
    assert_eq!(
        bytes(&ComposerAction::SubmitQuestion, screen!("multi-select-own-answer")),
        b"\x1b[A",
        "Enter on the write-in row would open the text field"
    );
    assert_eq!(bytes(&ComposerAction::SkipQuestion, screen!("multi-select")), b"\x1b");
    assert_eq!(
        bytes(&ComposerAction::SkipQuestion, screen!("two-multi-select")),
        b"\x1b[C"
    );
    assert_eq!(
        plan(&ComposerAction::SubmitQuestion, screen!("two-multi-select")),
        ComposerWriteOutcome::Refused(ComposerError::QuestionHasNoAnswer),
        "Enter without a tick sends an empty answer"
    );
    let second = ComposerAction::SwitchQuestionTab { tab: 1 };
    assert_eq!(bytes(&second, screen!("two-questions")), b"\x1b[C");
}

/// The digit opens the write-in field, also when the cursor is on that row.
#[test]
fn an_own_answer_opens_the_text_field_first() {
    for (screen, digit) in [
        (screen!("multi-select"), "4"),
        (screen!("multi-select-own-answer"), "4"),
        (screen!("two-multi-select"), "3"),
    ] {
        let (written, draft, error) = send("Fig", screen, screen!("own-answer-open"));
        assert_eq!(error, None);
        let paste = format!("{digit}\x1b[200~Fig\x1b[201~").into_bytes();
        assert_eq!(written, vec![paste, b"\r".to_vec()]);
        assert!(draft.is_empty());
    }
}

/// A digit in the open field is text, so the card gives no option to choose.
#[test]
fn an_open_text_field_takes_no_option_and_no_second_answer() {
    let screen = screen!("own-answer-open");
    assert_eq!(agy(screen), PanelAgentState::QuestionOpen(QuestionCardForm::Fallback));
    for action in [
        ComposerAction::AnswerQuestion { option: 0 },
        ComposerAction::SubmitQuestion,
    ] {
        assert!(!matches!(plan(&action, screen), ComposerWriteOutcome::Write(_)));
    }
    let (written, draft, error) = send("Plum", screen, screen);
    assert!(written.is_empty() && error.is_some(), "{written:?} {error:?}");
    assert_eq!(draft.text, "Plum");
}

/// A paste and an Enter in a permission prompt choose its first answer.
#[test]
fn a_message_never_reaches_a_permission_prompt_or_a_menu() {
    for screen in [
        screen!("command"),
        screen!("command-60-columns"),
        screen!("command-amend"),
        screen!("edit"),
        screen!("file-access-60-columns"),
        screen!("model-menu"),
    ] {
        let (written, draft, error) = send("Hello", screen, screen);
        assert!(written.is_empty() && error.is_some(), "{written:?} {error:?}");
        assert_eq!(draft.text, "Hello");
    }
}

/// The prompt can open between the paste of a message and its Enter.
#[test]
fn a_form_that_opens_after_the_paste_gets_no_enter() {
    for later in [
        screen!("command"),
        screen!("edit"),
        screen!("question"),
        screen!("multi-select"),
        screen!("model-menu"),
    ] {
        for start in [PanelAgentState::WaitingForInput, PanelAgentState::Working] {
            let (written, draft, error) =
                replay_submit(AgentKind::Agy, start, agy(later), sample_draft("Hello", false), true);
            assert_eq!(written, vec![b"\x1b[200~Hello\x1b[201~".to_vec()], "no Enter");
            assert!(error.is_some());
            assert_eq!(draft.text, "Hello");
        }
    }
}

#[test]
fn the_cursor_row_comes_from_the_screen() {
    let focus = |screen| match agy(screen) {
        PanelAgentState::QuestionOpen(form) => Some(form.focus()),
        _ => None,
    };
    assert_eq!(focus(screen!("multi-select")), Some(QuestionFocus::Choice));
    assert_eq!(
        focus(screen!("multi-select-own-answer")),
        Some(QuestionFocus::OwnAnswer)
    );
    let enter = ComposerAction::ForwardKey(ForwardedKey::Enter);
    assert_eq!(
        plan(&enter, screen!("multi-select-own-answer")),
        plan(&ComposerAction::SubmitQuestion, screen!("multi-select-own-answer"))
    );
}
