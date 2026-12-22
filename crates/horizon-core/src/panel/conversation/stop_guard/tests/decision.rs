//! The pure decisions, cell by cell.

use std::time::{Duration, Instant};

use super::at_millis;
use crate::agents::AgentStatus;
use crate::panel::conversation::composer::PanelAgentState;
use crate::panel::conversation::stop_guard::{
    InterruptDecision, InterruptPath, STOP_FALLBACK_RELEASE_AFTER, STOP_POST_COOLDOWN, StopGuard, StopWindowFacts,
    SubmitPath, decide_interrupt, decide_submit, in_stop_window,
};
use horizon_conversation::{PermissionPromptForm, QuestionCardForm};

const ALL_PATHS: [InterruptPath; 4] = [
    InterruptPath::ComposerWhileWorking,
    InterruptPath::ComposerWhileIdle,
    InterruptPath::TerminalHandler,
    InterruptPath::CardOrOverlay,
];

/// Expected decision, written as a second total table so a changed cell in
/// `decide_interrupt` fails here.
const fn expected(path: InterruptPath, in_window: bool) -> InterruptDecision {
    match path {
        InterruptPath::CardOrOverlay => InterruptDecision::Write,
        InterruptPath::ComposerWhileWorking => {
            if in_window {
                InterruptDecision::Swallow
            } else {
                InterruptDecision::WriteAsStop
            }
        }
        InterruptPath::ComposerWhileIdle | InterruptPath::TerminalHandler => {
            if in_window {
                InterruptDecision::Swallow
            } else {
                InterruptDecision::Write
            }
        }
    }
}

#[test]
fn decide_interrupt_covers_every_path_at_every_window_position() {
    let t0 = Instant::now();
    // (offset from the last Stop in microseconds, inside the window)
    let offsets = [
        (0_u64, true),
        (1, true),
        (150_000, true),
        (599_999, true),
        (600_000, false),
        (600_001, false),
        (2_000_000, false),
        (3_600_000_000, false),
    ];
    for path in ALL_PATHS {
        assert_eq!(
            decide_interrupt(t0, None, path),
            expected(path, false),
            "{path:?} with no Stop recorded"
        );
        for (micros, inside) in offsets {
            let now = t0 + Duration::from_micros(micros);
            assert_eq!(in_stop_window(now, Some(t0)), inside, "+{micros} us");
            assert_eq!(
                decide_interrupt(now, Some(t0), path),
                expected(path, inside),
                "{path:?} at +{micros} us"
            );
        }
        // A time before the recorded Stop counts as inside the window.
        assert_eq!(
            decide_interrupt(t0, Some(t0 + Duration::from_millis(5)), path),
            expected(path, true),
            "{path:?} before the recorded Stop"
        );
    }
    assert_eq!(STOP_POST_COOLDOWN, Duration::from_millis(600));
}

#[test]
fn interrupt_path_covers_every_agent_state() {
    let cases = [
        (PanelAgentState::Working, InterruptPath::ComposerWhileWorking),
        (PanelAgentState::WaitingForInput, InterruptPath::ComposerWhileIdle),
        (PanelAgentState::Starting, InterruptPath::ComposerWhileIdle),
        (PanelAgentState::Exited, InterruptPath::ComposerWhileIdle),
        (PanelAgentState::AlternateScreen, InterruptPath::ComposerWhileIdle),
        (PanelAgentState::OverlayOpen, InterruptPath::CardOrOverlay),
        (
            PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
            InterruptPath::CardOrOverlay,
        ),
        (
            PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            InterruptPath::CardOrOverlay,
        ),
    ];
    // Only the card of waiting questions reads the work status.
    for (state, path) in cases {
        for status_active in [false, true] {
            assert_eq!(InterruptPath::for_composer(state, status_active), path, "{state:?}");
        }
    }
    let queued = PanelAgentState::QuestionOpen(QuestionCardForm::Queued);
    assert_eq!(
        InterruptPath::for_composer(queued, true),
        InterruptPath::ComposerWhileWorking
    );
    assert_eq!(
        InterruptPath::for_composer(queued, false),
        InterruptPath::ComposerWhileIdle
    );
    assert_eq!(
        InterruptPath::for_terminal_handler(false),
        InterruptPath::TerminalHandler
    );
    assert_eq!(InterruptPath::for_terminal_handler(true), InterruptPath::CardOrOverlay);
}

#[test]
fn decide_submit_covers_every_cell() {
    for path in [SubmitPath::SendButtonClick, SubmitPath::EnterKey] {
        for in_window in [false, true] {
            for prompt_restored in [false, true] {
                for text_edited in [false, true] {
                    let facts = StopWindowFacts {
                        in_window,
                        prompt_restored,
                        text_edited,
                    };
                    let refused = in_window
                        && !text_edited
                        && match path {
                            SubmitPath::SendButtonClick => true,
                            SubmitPath::EnterKey => prompt_restored,
                        };
                    assert_eq!(decide_submit(facts, path), !refused, "{path:?} {facts:?}");
                }
            }
        }
    }
}

#[test]
fn only_a_composer_stop_starts_the_window_and_a_swallowed_key_does_not_move_it() {
    let t0 = Instant::now();
    let mut guard = StopGuard::new();

    // Keys with no Stop recorded are written and record nothing.
    for path in [
        InterruptPath::ComposerWhileIdle,
        InterruptPath::TerminalHandler,
        InterruptPath::CardOrOverlay,
    ] {
        assert_eq!(guard.apply_interrupt(path, None, t0), InterruptDecision::Write);
        assert_eq!(
            guard.apply_interrupt(path, None, at_millis(t0, 100)),
            InterruptDecision::Write
        );
        assert_eq!(guard.last_stop_at(), None, "{path:?} must not start a window");
    }

    let stop_at = at_millis(t0, 1_000);
    assert_eq!(
        guard.apply_interrupt(InterruptPath::ComposerWhileWorking, Some("Working"), stop_at),
        InterruptDecision::WriteAsStop
    );
    assert_eq!(guard.last_stop_at(), Some(stop_at));

    // Swallowed keys at +300 ms and +599 ms do not move the window.
    for millis in [300, 599] {
        for path in [
            InterruptPath::ComposerWhileWorking,
            InterruptPath::ComposerWhileIdle,
            InterruptPath::TerminalHandler,
        ] {
            assert_eq!(
                guard.apply_interrupt(path, Some("Working"), at_millis(stop_at, millis)),
                InterruptDecision::Swallow
            );
        }
        assert_eq!(
            guard.apply_interrupt(InterruptPath::CardOrOverlay, None, at_millis(stop_at, millis)),
            InterruptDecision::Write
        );
    }
    assert_eq!(guard.last_stop_at(), Some(stop_at));

    // At +600 ms a plain key is written and starts no window.
    assert_eq!(
        guard.apply_interrupt(InterruptPath::TerminalHandler, None, at_millis(stop_at, 600)),
        InterruptDecision::Write
    );
    assert_eq!(guard.last_stop_at(), Some(stop_at));

    // A Stop after the window is written again while the agent still works.
    let second_stop = at_millis(stop_at, 700);
    assert_eq!(
        guard.apply_interrupt(InterruptPath::ComposerWhileWorking, Some("Working"), second_stop),
        InterruptDecision::WriteAsStop
    );
    assert_eq!(guard.last_stop_at(), Some(second_stop));

    guard.reset();
    assert_eq!(guard.last_stop_at(), None);
    assert_eq!(guard, StopGuard::new());
}

#[test]
fn a_stop_behind_the_waiting_card_swallows_the_repeated_key() {
    let queued = PanelAgentState::QuestionOpen(QuestionCardForm::Queued);
    let t0 = Instant::now();
    let mut guard = StopGuard::new();

    // The agent works behind the card: the key is a Stop.
    assert_eq!(
        guard.apply_interrupt(InterruptPath::for_composer(queued, true), Some("Working"), t0),
        InterruptDecision::WriteAsStop
    );
    // The agent stops and the status row leaves. A key that the person
    // repeats by habit must not reach the idle program.
    assert_eq!(
        guard.apply_interrupt(InterruptPath::for_composer(queued, false), None, at_millis(t0, 150)),
        InterruptDecision::Swallow
    );
    // After the window the idle path writes the key and starts no window.
    let later = at_millis(t0, 600);
    assert_eq!(
        guard.apply_interrupt(InterruptPath::for_composer(queued, false), None, later),
        InterruptDecision::Write
    );
    assert_eq!(guard.last_stop_at(), Some(t0));

    // A card with no status row never starts a window.
    let mut idle = StopGuard::new();
    assert_eq!(
        idle.apply_interrupt(InterruptPath::for_composer(queued, false), None, t0),
        InterruptDecision::Write
    );
    assert_eq!(idle.last_stop_at(), None);
}

#[test]
fn send_and_enter_blocks_follow_the_window_the_restore_and_a_text_edit() {
    let t0 = Instant::now();
    let fresh = StopGuard::new();
    assert!(!fresh.is_send_button_disabled(t0));
    assert!(!fresh.is_enter_submit_blocked(t0));

    let mut guard = StopGuard::new();
    let _ = guard.apply_interrupt(InterruptPath::ComposerWhileWorking, None, t0);
    assert!(guard.is_send_button_disabled(at_millis(t0, 100)));
    assert!(!guard.is_enter_submit_blocked(at_millis(t0, 100)));

    guard.note_prompt_restored(at_millis(t0, 136));
    assert!(guard.is_enter_submit_blocked(at_millis(t0, 500)));
    assert!(guard.is_send_button_disabled(at_millis(t0, 599)));
    assert!(!guard.is_enter_submit_blocked(at_millis(t0, 600)));
    assert!(!guard.is_send_button_disabled(at_millis(t0, 600)));

    // A text edit lifts Send and Enter at once. Interrupt-like keys stay
    // swallowed until the window ends.
    let mut edited = guard.clone();
    edited.note_user_text_edit();
    assert!(!edited.is_send_button_disabled(at_millis(t0, 200)));
    assert!(!edited.is_enter_submit_blocked(at_millis(t0, 200)));
    for path in [
        InterruptPath::ComposerWhileWorking,
        InterruptPath::ComposerWhileIdle,
        InterruptPath::TerminalHandler,
    ] {
        assert_eq!(
            edited.decide_interrupt(path, at_millis(t0, 200)),
            InterruptDecision::Swallow
        );
    }

    // A restore after the window does not block Enter.
    let mut late = StopGuard::new();
    let _ = late.apply_interrupt(InterruptPath::ComposerWhileWorking, None, t0);
    late.note_prompt_restored(at_millis(t0, 650));
    assert!(!late.is_enter_submit_blocked(at_millis(t0, 650)));

    // A later Stop starts a clean record.
    let _ = edited.apply_interrupt(InterruptPath::ComposerWhileWorking, None, at_millis(t0, 5_000));
    assert!(edited.is_send_button_disabled(at_millis(t0, 5_100)));
    assert!(!edited.is_enter_submit_blocked(at_millis(t0, 5_100)));
}

#[test]
fn stuck_working_status_shows_send_two_seconds_after_stop_and_never_swallows_a_key() {
    let t0 = Instant::now();
    let text = Some("StuckWorking (12s)");
    let mut guard = StopGuard::new();

    // No Stop recorded: the raw state is kept.
    assert_eq!(
        guard.effective_agent_state(PanelAgentState::Working, AgentStatus::Idle, text, at_millis(t0, 9_000)),
        PanelAgentState::Working
    );

    let _ = guard.apply_interrupt(InterruptPath::ComposerWhileWorking, text, t0);
    let release = t0 + STOP_FALLBACK_RELEASE_AFTER;
    let before = release
        .checked_sub(Duration::from_millis(1))
        .expect("an Instant two seconds after now has an earlier millisecond");
    assert_eq!(
        guard.effective_agent_state(PanelAgentState::Working, AgentStatus::Idle, text, before),
        PanelAgentState::Working
    );
    assert_eq!(
        guard.effective_agent_state(PanelAgentState::Working, AgentStatus::Idle, text, release),
        PanelAgentState::WaitingForInput
    );
    // New output, a changed status text, and every other raw state keep the
    // raw state.
    assert_eq!(
        guard.effective_agent_state(PanelAgentState::Working, AgentStatus::Working, text, release),
        PanelAgentState::Working
    );
    assert_eq!(
        guard.effective_agent_state(
            PanelAgentState::Working,
            AgentStatus::Idle,
            Some("StuckWorking (13s)"),
            release
        ),
        PanelAgentState::Working
    );
    assert_eq!(
        guard.effective_agent_state(PanelAgentState::Working, AgentStatus::Idle, None, release),
        PanelAgentState::Working
    );
    for raw in [
        PanelAgentState::WaitingForInput,
        PanelAgentState::Exited,
        PanelAgentState::AlternateScreen,
        PanelAgentState::OverlayOpen,
    ] {
        assert_eq!(guard.effective_agent_state(raw, AgentStatus::Idle, text, release), raw);
    }

    // The shown state never swallows a key: after the window each path writes.
    assert_eq!(
        guard.decide_interrupt(InterruptPath::ComposerWhileIdle, release),
        InterruptDecision::Write
    );
    assert_eq!(
        guard.decide_interrupt(InterruptPath::ComposerWhileWorking, release),
        InterruptDecision::WriteAsStop
    );

    // A later Stop replaces the record, so the two seconds start again.
    let _ = guard.apply_interrupt(InterruptPath::ComposerWhileWorking, text, release);
    assert_eq!(
        guard.effective_agent_state(
            PanelAgentState::Working,
            AgentStatus::Idle,
            text,
            at_millis(release, 100)
        ),
        PanelAgentState::Working
    );
}

#[test]
fn output_after_the_release_time_ends_the_stuck_state_until_the_next_stop() {
    let t0 = Instant::now();
    let text = Some("Working (3s)");
    let release = t0 + STOP_FALLBACK_RELEASE_AFTER;
    let later = at_millis(t0, 60_000);
    let shown =
        |guard: &StopGuard, now| guard.effective_agent_state(PanelAgentState::Working, AgentStatus::Idle, text, now);
    let mut guard = StopGuard::new();
    guard.note_output(t0);
    let _ = guard.apply_interrupt(InterruptPath::ComposerWhileWorking, text, t0);

    // The last output of the stopped turn does not end the exception.
    guard.note_output(at_millis(t0, 1_999));
    assert_eq!(shown(&guard, later), PanelAgentState::WaitingForInput);

    // A later turn prints, and its clock shows the same text again.
    guard.note_output(release);
    assert_eq!(shown(&guard, later), PanelAgentState::Working);

    let _ = guard.apply_interrupt(InterruptPath::ComposerWhileWorking, text, later);
    assert_eq!(
        shown(&guard, later + STOP_FALLBACK_RELEASE_AFTER),
        PanelAgentState::WaitingForInput
    );
}

#[test]
fn next_wake_names_the_window_end_then_the_stuck_check_then_nothing() {
    let t0 = Instant::now();
    let mut guard = StopGuard::new();
    assert_eq!(guard.next_wake(t0), None);
    let _ = guard.apply_interrupt(InterruptPath::ComposerWhileWorking, None, t0);
    assert_eq!(guard.next_wake(t0), Some(t0 + STOP_POST_COOLDOWN));
    assert_eq!(
        guard.next_wake(t0 + STOP_POST_COOLDOWN),
        Some(t0 + STOP_FALLBACK_RELEASE_AFTER)
    );
    assert_eq!(guard.next_wake(t0 + STOP_FALLBACK_RELEASE_AFTER), None);
}
