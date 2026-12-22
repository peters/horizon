//! Keys for the multi-select form of Claude Code 2.1.355. Each expected byte
//! string was sent to the real program, which did what the test name says.

use horizon_conversation::{AgentKind, ComposerAction, ForwardedKey, Question, QuestionCardForm, QuestionOption};

use super::composer_replay::{read_fixture_text, state_from_screen};
use crate::panel::conversation::composer::{
    ComposerWriteOutcome, PanelAgentState, plan_composer_action, plan_panel_submit, plan_question_tab_switch_bytes,
};

/// Rows from the cursor to `Submit`: an option, the free-text row, `Submit`.
const ON_FIRST_OF_THREE: usize = 4;
const ON_FREE_TEXT: usize = 1;
const ON_SUBMIT: usize = 0;

fn form(submit_steps: usize, tabs: usize) -> QuestionCardForm {
    let option = |label: &str| QuestionOption {
        label: label.to_owned(),
        description: None,
        selected: false,
    };
    let question = Question {
        title: "Which tools do you have?".to_owned(),
        prompt: None,
        options: vec![option("Rake"), option("Hose"), option("Spade")],
        multi_select: true,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: true,
        submit_steps: Some(submit_steps),
    };
    match QuestionCardForm::from_question(&question) {
        QuestionCardForm::MultiSelect {
            option_count,
            free_text_option,
            has_cursor,
            submit_steps,
            ..
        } => QuestionCardForm::MultiSelect {
            option_count,
            free_text_option,
            tab_count: tabs,
            active_tab: (tabs > 1).then_some(1),
            has_cursor,
            submit_steps,
        },
        other => panic!("expected a multi-select form, got {other:?}"),
    }
}

fn written(action: &ComposerAction, form: QuestionCardForm) -> Vec<u8> {
    match plan_composer_action(action, AgentKind::Claude, PanelAgentState::QuestionOpen(form), true) {
        ComposerWriteOutcome::Write(plan) => {
            assert_eq!(plan.follow_up, None, "one write holds all keys");
            plan.initial
        }
        other => panic!("{action:?} wrote nothing: {other:?}"),
    }
}

#[test]
fn submit_and_enter_go_to_the_submit_row_first() {
    for action in [
        ComposerAction::SubmitQuestion,
        ComposerAction::ForwardKey(ForwardedKey::Enter),
    ] {
        for (steps, keys) in [
            (ON_FIRST_OF_THREE, b"\x1b[B\x1b[B\x1b[B\x1b[B\r".as_slice()),
            (ON_FREE_TEXT, b"\x1b[B\r"),
            (ON_SUBMIT, b"\r"),
        ] {
            assert_eq!(written(&action, form(steps, 1)), keys, "{action:?} {steps}");
        }
    }
}

#[test]
fn an_option_digit_works_from_the_two_last_rows() {
    let action = ComposerAction::AnswerQuestion { option: 1 };
    for (steps, keys) in [
        (ON_FIRST_OF_THREE, b"2".as_slice()),
        (ON_FREE_TEXT, b"\x1b[A2"),
        (ON_SUBMIT, b"\x1b[A\x1b[A2"),
    ] {
        assert_eq!(written(&action, form(steps, 1)), keys, "{steps}");
    }
}

#[test]
fn a_typed_answer_starts_from_an_option_row() {
    for (steps, prefix) in [
        (ON_FIRST_OF_THREE, b"4".as_slice()),
        (ON_FREE_TEXT, b"\x1b[A4"),
        (ON_SUBMIT, b"\x1b[A\x1b[A4"),
    ] {
        let state = PanelAgentState::QuestionOpen(form(steps, 1));
        let plan = plan_panel_submit("Twine", &[], state, true).expect("a typed answer");
        assert_eq!(plan.initial, [prefix, b"\x1b[200~Twine\x1b[201~"].concat(), "{steps}");
        assert_eq!(plan.follow_up.map(|write| write.bytes), Some(b"\r".to_vec()));
    }
}

#[test]
fn the_tab_keys_work_from_the_two_last_rows() {
    for (steps, up) in [
        (ON_FIRST_OF_THREE, b"".as_slice()),
        (ON_FREE_TEXT, b"\x1b[A"),
        (ON_SUBMIT, b"\x1b[A\x1b[A"),
    ] {
        let form = form(steps, 3);
        for (action, key) in [
            (ComposerAction::SkipQuestion, b"\t".as_slice()),
            (ComposerAction::ForwardKey(ForwardedKey::Tab), b"\t"),
            (ComposerAction::ForwardKey(ForwardedKey::ArrowLeft), b"\x1b[D"),
            (ComposerAction::ForwardKey(ForwardedKey::ArrowRight), b"\x1b[C"),
        ] {
            assert_eq!(written(&action, form), [up, key].concat(), "{action:?} {steps}");
        }
        let plan = plan_question_tab_switch_bytes(form, 0).expect("a tab switch");
        assert_eq!(plan.initial, [up, b"\x1b[D"].concat());
    }
}

/// The arrows, Space and Escape have their own meaning on each row.
#[test]
fn other_keys_go_to_the_form_unchanged() {
    for key in [
        ForwardedKey::ArrowUp,
        ForwardedKey::ArrowDown,
        ForwardedKey::Space,
        ForwardedKey::Esc,
    ] {
        assert_eq!(
            written(&ComposerAction::ForwardKey(key), form(ON_SUBMIT, 1)),
            key.terminal_bytes(),
            "{key:?}"
        );
    }
}

#[test]
fn a_form_without_a_proved_place_gets_the_plain_keys() {
    let QuestionCardForm::MultiSelect {
        option_count,
        free_text_option,
        tab_count,
        active_tab,
        has_cursor,
        ..
    } = form(ON_SUBMIT, 1)
    else {
        unreachable!("form() returns a multi-select form");
    };
    let form = QuestionCardForm::MultiSelect {
        option_count,
        free_text_option,
        tab_count,
        active_tab,
        has_cursor,
        submit_steps: None,
    };
    assert_eq!(written(&ComposerAction::SubmitQuestion, form), b"\r");
    assert_eq!(written(&ComposerAction::AnswerQuestion { option: 0 }, form), b"1");
}

/// A single-select form has no `Submit` row: Enter selects the option.
#[test]
fn a_recorded_single_select_form_keeps_plain_enter() {
    let state = state_from_screen(AgentKind::Claude, &read_fixture_text("claude-question-multi-open.txt"));
    let PanelAgentState::QuestionOpen(form @ QuestionCardForm::SingleSelect { .. }) = state else {
        panic!("expected a single-select form, got {state:?}");
    };
    assert_eq!(written(&ComposerAction::ForwardKey(ForwardedKey::Enter), form), b"\r");
}

#[test]
fn a_recorded_multi_select_form_is_sent_from_its_cursor_row() {
    let state = state_from_screen(AgentKind::Claude, &read_fixture_text("q3-multi-select.txt"));
    let PanelAgentState::QuestionOpen(form @ QuestionCardForm::MultiSelect { submit_steps, .. }) = state else {
        panic!("expected a multi-select form, got {state:?}");
    };
    let steps = submit_steps.expect("the recorded form has a cursor and a Submit row");
    assert_eq!(
        written(&ComposerAction::SubmitQuestion, form),
        [b"\x1b[B".repeat(usize::from(steps)), b"\r".to_vec()].concat()
    );
}
