//! Replay of the recorded Claude Code multi-question `Ask <tabs> Submit`
//! screens through the real reader, state derivation and composer planner.

use horizon_conversation::{
    AgentKind, ComposerAction, ComposerError, ForwardedKey, QuestionCardForm, TerminalWritePlan,
};

use super::composer_replay::{read_fixture_text, state_from_screen};
use crate::panel::conversation::composer::{ComposerWriteOutcome, PanelAgentState, plan_composer_action};

#[test]
fn real_claude_multi_question_tabs_answer_by_digit_through_every_recorded_screen() {
    let plan = |action: ComposerAction, state| plan_composer_action(&action, AgentKind::Claude, state, true);
    let write = |bytes: &[u8]| {
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: bytes.to_vec(),
            follow_up: None,
        })
    };
    let single = |tab_count| QuestionCardForm::SingleSelect {
        option_count: 2,
        free_text_option: Some(3),
        tab_count,
    };
    let review_form = QuestionCardForm::Review {
        option_count: 2,
        tab_count: 3,
    };
    for (fixture, form, option, digit) in [
        ("claude-question-multi-open.txt", single(2), 0, b"1"),
        ("claude-question-multi-next.txt", single(3), 1, b"2"),
        ("claude-question-multi-review.txt", review_form, 0, b"1"),
    ] {
        let state = state_from_screen(AgentKind::Claude, &read_fixture_text(fixture));
        assert_eq!(state, PanelAgentState::QuestionOpen(form), "{fixture}");
        let answer = plan(ComposerAction::AnswerQuestion { option }, state);
        assert_eq!(answer, write(digit), "{fixture} must answer with the option digit");
        let arrow = plan(ComposerAction::ForwardKey(ForwardedKey::ArrowRight), state);
        assert_eq!(
            arrow,
            write(b"\x1b[C"),
            "{fixture} must switch tabs with the arrow keys"
        );
    }

    let submit = |text: &str| ComposerAction::Submit {
        text: text.to_owned(),
        attachments: Vec::new(),
    };
    let first_tab = state_from_screen(AgentKind::Claude, &read_fixture_text("claude-question-multi-open.txt"));
    let ComposerWriteOutcome::Write(free_text) = plan(submit("Midday low tide"), first_tab) else {
        panic!("free text on a tab must write");
    };
    assert!(
        free_text.initial.starts_with(b"3"),
        "free text opens the Type something else row first"
    );
    assert_eq!(free_text.follow_up.map(|delayed| delayed.bytes), Some(b"\r".to_vec()));

    let review = state_from_screen(
        AgentKind::Claude,
        &read_fixture_text("claude-question-multi-review.txt"),
    );
    assert_eq!(
        plan(submit("later"), review),
        ComposerWriteOutcome::Refused(ComposerError::QuestionRequiresChoice)
    );
}
