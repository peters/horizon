//! Keys that answer a question card, replayed against screens of Claude Code
//! 2.1.355. Each expected key was first tried in the real program.

use std::time::{Duration, Instant};

use horizon_conversation::{
    AgentKind, ComposerAction, ComposerError, ForwardedKey, PROMPT_SUBMIT_ENTER_DELAY, QuestionCardForm, QuestionFocus,
};

use super::composer_replay::state_from_screen;
use crate::panel::PanelId;
use crate::panel::conversation::composer::{
    ComposerWriteOutcome, DelayedTerminalWrites, PanelAgentState, StepAdvanceOutcome, answers_question,
    follow_up_steps, plan_composer_action,
};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-",
            $name,
            ".txt"
        ))
    };
}

const MULTI_OPEN: &str = screen!("multi-open");
const MULTI_OWN_EMPTY: &str = screen!("multi-own-empty");
const MULTI_OWN_FILLED: &str = screen!("multi-own-filled");
const MULTI_SUBMIT_ROW: &str = screen!("multi-submit-row");
const SINGLE_OWN_EMPTY: &str = screen!("single-own-empty");
const TABS_OPEN: &str = screen!("tabs-open");
const TABS_OWN_FILLED: &str = screen!("tabs-own-filled");
const TABS_NEXT_ROW: &str = screen!("tabs-next-row");
const TABS_REVIEW: &str = screen!("tabs-review");

const PANEL: PanelId = PanelId(7);

fn claude(screen: &str) -> PanelAgentState {
    state_from_screen(AgentKind::Claude, screen)
}

fn agy_multi(focus: QuestionFocus, active_tab: Option<usize>) -> PanelAgentState {
    PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
        option_count: 3,
        free_text_option: Some(4),
        tab_count: if active_tab.is_some() { 2 } else { 0 },
        active_tab,
        has_cursor: true,
        focus,
    })
}

fn first_bytes(action: &ComposerAction, kind: AgentKind, state: PanelAgentState) -> Vec<u8> {
    match plan_composer_action(action, kind, state, true) {
        ComposerWriteOutcome::Write(plan) => plan.initial,
        other => panic!("expected a write for {action:?}, got {other:?}"),
    }
}

/// Send `action` in the first of `states`, then show the other states at their
/// time offsets. Returns the writes and the reason of a stop.
pub(super) fn play(
    action: &ComposerAction,
    kind: AgentKind,
    start: PanelAgentState,
    later: &[(u64, PanelAgentState)],
) -> (Vec<Vec<u8>>, Option<ComposerError>) {
    let ComposerWriteOutcome::Write(plan) = plan_composer_action(action, kind, start, true) else {
        panic!("expected a write for {action:?}");
    };
    let begin = Instant::now();
    let mut written = vec![plan.initial];
    let mut writes = DelayedTerminalWrites::new();
    if let Some(write) = plan.follow_up {
        writes.schedule_steps(PANEL, begin, follow_up_steps(action, kind, start, write), None);
    }
    for tick in 0..500_u64 {
        let elapsed = tick * 10;
        let state = later
            .iter()
            .rev()
            .find(|(from, _)| *from <= elapsed)
            .map_or(start, |(_, state)| *state);
        for (_, outcome) in writes.advance_due(begin + Duration::from_millis(elapsed), |_| Some(state)) {
            match outcome {
                StepAdvanceOutcome::Write { bytes, .. } => written.push(bytes),
                StepAdvanceOutcome::Aborted { reason, .. } => return (written, Some(reason)),
            }
        }
    }
    assert!(writes.is_empty(), "a sequence must end");
    (written, None)
}

pub(super) fn message(text: &str) -> ComposerAction {
    ComposerAction::Submit {
        text: text.to_owned(),
        attachments: Vec::new(),
    }
}

#[test]
fn submit_goes_to_the_submit_row_before_its_enter() {
    let open = claude(MULTI_OPEN);
    let (written, error) = play(
        &ComposerAction::SubmitQuestion,
        AgentKind::Claude,
        open,
        &[(20, claude(MULTI_SUBMIT_ROW))],
    );
    assert_eq!((written, error), (vec![b"\t".to_vec(), b"\r".to_vec()], None));

    assert_eq!(
        first_bytes(
            &ComposerAction::SubmitQuestion,
            AgentKind::Claude,
            claude(MULTI_SUBMIT_ROW)
        ),
        b"\r"
    );
}

#[test]
fn submit_waits_for_a_slow_row_and_stops_without_an_enter() {
    let open = claude(MULTI_OPEN);
    let submit = ComposerAction::SubmitQuestion;

    let slow = [(1_500, claude(MULTI_SUBMIT_ROW))];
    let (written, error) = play(&submit, AgentKind::Claude, open, &slow);
    assert_eq!((written.len(), error), (2, None), "a slow link still gets its Enter");

    let (written, error) = play(&submit, AgentKind::Claude, open, &[]);
    assert_eq!(written, vec![b"\t".to_vec()], "Enter on an option would tick it");
    assert_eq!(error, Some(ComposerError::SubmitStateChanged));

    let gone = [(20, PanelAgentState::Working)];
    let (written, error) = play(&submit, AgentKind::Claude, open, &gone);
    assert_eq!(written, vec![b"\t".to_vec()], "the question closed in another place");
    assert_eq!(error, Some(ComposerError::AgentBusy));
}

#[test]
fn an_option_key_leaves_the_own_answer_row_first() {
    let answer = ComposerAction::AnswerQuestion { option: 1 };
    for (screen, bytes) in [
        (MULTI_OPEN, b"2".as_slice()),
        (MULTI_SUBMIT_ROW, b"2"),
        (MULTI_OWN_EMPTY, b"\x1b[A2"),
        (MULTI_OWN_FILLED, b"\x1b[A2"),
        (SINGLE_OWN_EMPTY, b"\x1b[A2"),
        (TABS_OWN_FILLED, b"\x1b[A2"),
    ] {
        assert_eq!(
            first_bytes(&answer, AgentKind::Claude, claude(screen)),
            bytes,
            "{screen}"
        );
    }
}

#[test]
fn an_own_answer_has_no_option_digit_in_its_text() {
    assert_eq!(
        first_bytes(&message("Fig"), AgentKind::Claude, claude(MULTI_OPEN)),
        b"4\x1b[200~Fig\x1b[201~"
    );
    for screen in [MULTI_OWN_EMPTY, SINGLE_OWN_EMPTY] {
        assert_eq!(
            first_bytes(&message("Fig"), AgentKind::Claude, claude(screen)),
            b"\x1b[200~Fig\x1b[201~",
            "the digit would become text: {screen}"
        );
    }
}

#[test]
fn an_own_answer_in_a_multi_select_is_submitted_from_the_submit_row() {
    let enter = u64::try_from(PROMPT_SUBMIT_ENTER_DELAY.as_millis()).expect("short delay");
    let later = [(20, claude(MULTI_OWN_FILLED)), (enter + 20, claude(MULTI_SUBMIT_ROW))];
    let (written, error) = play(&message("Fig"), AgentKind::Claude, claude(MULTI_OPEN), &later);
    assert_eq!(error, None);
    assert_eq!(
        written,
        vec![b"4\x1b[200~Fig\x1b[201~".to_vec(), b"\t".to_vec(), b"\r".to_vec()]
    );
}

#[test]
fn a_form_with_several_questions_goes_to_its_next_question() {
    let submit = ComposerAction::SubmitQuestion;
    let (written, error) = play(&submit, AgentKind::Claude, claude(TABS_OPEN), &[]);
    assert_eq!((written, error), (vec![b"\t".to_vec()], None));

    let next = [(20, claude(TABS_NEXT_ROW))];
    let (written, error) = play(&submit, AgentKind::Claude, claude(TABS_OWN_FILLED), &next);
    assert_eq!((written, error), (vec![b"\t".to_vec(), b"\r".to_vec()], None));

    let review = claude(TABS_REVIEW);
    assert!(
        matches!(
            review,
            PanelAgentState::QuestionOpen(QuestionCardForm::Review { option_count: 2, .. })
        ),
        "{review:?}"
    );
}

#[test]
fn enter_with_an_empty_draft_submits_a_multi_select() {
    let enter = ComposerAction::ForwardKey(ForwardedKey::Enter);
    let open = claude(MULTI_OPEN);
    assert_eq!(
        plan_composer_action(&enter, AgentKind::Claude, open, true),
        plan_composer_action(&ComposerAction::SubmitQuestion, AgentKind::Claude, open, true)
    );
}

#[test]
fn agy_submits_with_enter_on_an_option_row() {
    let submit = ComposerAction::SubmitQuestion;
    let on_option = agy_multi(QuestionFocus::Choice, None);
    assert_eq!(first_bytes(&submit, AgentKind::Agy, on_option), b"\r");

    let on_write_in = agy_multi(QuestionFocus::OwnAnswer, None);
    let (written, error) = play(&submit, AgentKind::Agy, on_write_in, &[(20, on_option)]);
    assert_eq!((written, error), (vec![b"\x1b[A".to_vec(), b"\r".to_vec()], None));

    let (written, error) = play(&submit, AgentKind::Agy, on_write_in, &[]);
    assert_eq!(written, vec![b"\x1b[A".to_vec()], "Enter would open the write-in field");
    assert_eq!(error, Some(ComposerError::SubmitStateChanged));

    let skip = ComposerAction::SkipQuestion;
    let first_of_two = agy_multi(QuestionFocus::Choice, Some(0));
    let last_of_two = agy_multi(QuestionFocus::Choice, Some(1));
    assert_eq!(first_bytes(&skip, AgentKind::Agy, first_of_two), b"\x1b[C");
    assert_eq!(first_bytes(&skip, AgentKind::Agy, last_of_two), b"\x1b");
}

#[test]
fn an_agent_without_proven_submit_keys_asks_for_the_terminal() {
    let open = agy_multi(QuestionFocus::Choice, None);
    for kind in [
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ] {
        assert_eq!(
            plan_composer_action(&ComposerAction::SubmitQuestion, kind, open, true),
            ComposerWriteOutcome::Refused(ComposerError::UnknownPromptRequiresTerminal),
            "{kind:?}"
        );
    }
}

#[test]
fn an_answer_waits_for_the_keys_of_the_answer_before_it() {
    let open = claude(MULTI_OPEN);
    for action in [
        ComposerAction::SubmitQuestion,
        ComposerAction::SkipQuestion,
        ComposerAction::AnswerQuestion { option: 0 },
        ComposerAction::ForwardKey(ForwardedKey::Space),
    ] {
        assert!(answers_question(&action, open), "{action:?}");
        assert!(
            !answers_question(&action, PanelAgentState::WaitingForInput),
            "{action:?}"
        );
    }
    let escape = ComposerAction::ForwardKey(ForwardedKey::Esc);
    assert!(!answers_question(&escape, open), "Escape must always work");
}
