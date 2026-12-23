//! Keys that answer the open form of the waiting Codex questions, replayed
//! against the recorded screens of Codex 0.179.0. Each expected key was first
//! tried in the real program.

use horizon_conversation::{AgentKind, ComposerAction, ComposerDraft, ComposerError, QuestionCardForm, QuestionFocus};

use super::composer_replay::{replay_submit, sample_draft, state_from_screen};
use super::question_plan::{message, play};
use crate::panel::conversation::composer::{ComposerWriteOutcome, PanelAgentState, plan_composer_action};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../horizon-conversation/tests/fixtures/codex-0-179-0-",
            $name,
            ".txt"
        ))
    };
}

const FORM: &str = screen!("form");

fn codex(screen: &str) -> PanelAgentState {
    state_from_screen(AgentKind::Codex, screen)
}

fn plan(action: &ComposerAction, screen: &str) -> ComposerWriteOutcome {
    plan_composer_action(action, AgentKind::Codex, codex(screen), true)
}

fn bytes(action: &ComposerAction, screen: &str) -> Vec<u8> {
    match plan(action, screen) {
        ComposerWriteOutcome::Write(plan) => plan.initial,
        other => panic!("expected a write for {action:?}, got {other:?}"),
    }
}

/// Send `text` with `screen` open. The Enter is due when `later` is open.
fn send(text: &str, screen: &str, later: &str) -> (Vec<Vec<u8>>, ComposerDraft, Option<ComposerError>) {
    replay_submit(
        AgentKind::Codex,
        codex(screen),
        codex(later),
        sample_draft(text, false),
        true,
    )
}

#[test]
fn an_option_sends_its_own_number() {
    for (screen, count) in [
        (FORM, 3),
        (screen!("form-first-of-two"), 2),
        (screen!("form-last-of-two"), 2),
        (screen!("form-long-60-columns"), 3),
    ] {
        for option in 0..count {
            let digit = b'1' + u8::try_from(option).expect("few options");
            assert_eq!(bytes(&ComposerAction::AnswerQuestion { option }, screen), [digit]);
        }
        let own_answer_row = ComposerAction::AnswerQuestion { option: count };
        assert!(!matches!(plan(&own_answer_row, screen), ComposerWriteOutcome::Write(_)));
    }
}

/// Codex shows a long paste as one short marker.
fn folded_paste() -> String {
    screen!("form-other-text").replace("Fig", "[Pasted Content 3199 chars]")
}

/// On the own-answer row a digit is text, so the key goes up first. Up leaves
/// the row at once, also from the last line of a text with several lines.
#[test]
fn an_option_leaves_the_own_answer_row_first() {
    let second = ComposerAction::AnswerQuestion { option: 1 };
    for screen in [
        screen!("form-other-empty"),
        screen!("form-other-text"),
        screen!("form-other-two-lines"),
        &folded_paste(),
    ] {
        assert_eq!(bytes(&second, screen), b"\x1b[A2");
    }
}

#[test]
fn an_own_answer_gets_its_enter_on_its_own_row() {
    for (screen, first) in [
        (FORM, &b"4\x1b[200~Fig\x1b[201~"[..]),
        // The empty text field is already open.
        (screen!("form-other-empty"), &b"\x1b[200~Fig\x1b[201~"[..]),
    ] {
        let (written, draft, error) = send("Fig", screen, screen!("form-other-text"));
        assert_eq!(error, None);
        assert_eq!(written, vec![first.to_vec(), b"\r".to_vec()]);
        assert!(draft.is_empty());
    }
    for (text, later) in [
        ("first line\nsecond line", screen!("form-other-two-lines")),
        (&"long text ".repeat(320), &folded_paste()),
    ] {
        let (written, _, error) = send(text, FORM, later);
        assert_eq!((written.len(), error), (2, None), "{text}");
    }
}

/// With the cursor on an option, Enter chooses that option.
#[test]
fn an_own_answer_never_chooses_an_option() {
    let fig = message("Fig");
    let paste = b"4\x1b[200~Fig\x1b[201~".to_vec();
    let (written, error) = play(&fig, AgentKind::Codex, codex(FORM), &[]);
    assert_eq!(
        (written, error),
        (vec![paste.clone()], Some(ComposerError::SubmitStateChanged))
    );
    let slow = [(1_500, codex(screen!("form-other-text")))];
    let (written, error) = play(&fig, AgentKind::Codex, codex(FORM), &slow);
    assert_eq!((written, error), (vec![paste.clone(), b"\r".to_vec()], None));

    for later in [
        screen!("form-last-of-two"),
        screen!("queue-after-message"),
        screen!("form-answered"),
    ] {
        let (written, draft, error) = send("Fig", FORM, later);
        assert_eq!(written, vec![paste.clone()], "no Enter");
        assert!(error.is_some());
        assert_eq!(draft.text, "Fig");
    }
}

#[test]
fn a_second_own_answer_does_not_join_the_first() {
    let screen = screen!("form-other-text");
    let (written, draft, error) = send("Plum", screen, screen);
    assert!(written.is_empty() && error.is_some(), "{written:?} {error:?}");
    assert_eq!(draft.text, "Plum");
}

/// The form can open between the paste of a message and its Enter.
#[test]
fn a_form_that_opens_after_the_paste_gets_no_enter() {
    for later in [FORM, screen!("form-other-empty"), screen!("form-other-text")] {
        for start in [PanelAgentState::WaitingForInput, PanelAgentState::Working] {
            let draft = sample_draft("Hello", false);
            let (written, draft, error) = replay_submit(AgentKind::Codex, start, codex(later), draft, true);
            assert_eq!(written, vec![b"\x1b[200~Hello\x1b[201~".to_vec()], "no Enter");
            assert!(error.is_some());
            assert_eq!(draft.text, "Hello");
        }
    }
}

#[test]
fn the_place_of_a_question_is_no_way_to_another_question() {
    let screen = screen!("form-first-of-two");
    let PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect { focus, active_tab, .. }) = codex(screen) else {
        panic!("{:?}", codex(screen));
    };
    assert_eq!((focus, active_tab), (QuestionFocus::Choice, None));
    for tab in 0..2 {
        assert_eq!(
            plan(&ComposerAction::SwitchQuestionTab { tab }, screen),
            ComposerWriteOutcome::NoWrite
        );
    }
}
