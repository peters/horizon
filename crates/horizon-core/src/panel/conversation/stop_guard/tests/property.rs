//! Property test of the Stop guard over random sequences of time steps, keys
//! on every path, view switches, and working or idle agent states.

use std::time::{Duration, Instant};

use proptest::prelude::*;

use crate::panel::conversation::stop_guard::{InterruptDecision, InterruptPath, STOP_POST_COOLDOWN, StopGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Conversation,
    Terminal,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// Time passes.
    Advance(Duration),
    /// The agent starts or ends a turn.
    SetWorking(bool),
    /// A card opens or closes.
    SetCardOpen(bool),
    /// The person switches the panel view.
    SwitchView,
    /// The Stop control, `Esc`, or `Ctrl+C` in the composer. It exists only
    /// in Conversation view.
    ComposerKey,
    /// `Esc` or `Ctrl+C` through the terminal keyboard handler.
    TerminalKey,
    /// The person edits the composer text.
    TextEdit,
    /// Stop prompt recovery restores the stopped prompt.
    PromptRestored,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (0_u64..900_000).prop_map(|micros| Step::Advance(Duration::from_micros(micros))),
        1 => (590_000_u64..610_000).prop_map(|micros| Step::Advance(Duration::from_micros(micros))),
        2 => any::<bool>().prop_map(Step::SetWorking),
        1 => any::<bool>().prop_map(Step::SetCardOpen),
        2 => Just(Step::SwitchView),
        6 => Just(Step::ComposerKey),
        6 => Just(Step::TerminalKey),
        1 => Just(Step::TextEdit),
        1 => Just(Step::PromptRestored),
    ]
}

/// One interrupt-like key and what the guard did with it.
#[derive(Clone, Copy, Debug)]
struct KeyRecord {
    at: Instant,
    path: InterruptPath,
    decision: InterruptDecision,
}

fn run(steps: &[Step]) -> Vec<KeyRecord> {
    let mut now = Instant::now();
    let mut guard = StopGuard::new();
    let mut view = View::Conversation;
    let mut working = false;
    let mut card_open = false;
    let mut keys = Vec::new();
    for &step in steps {
        match step {
            Step::Advance(by) => now += by,
            Step::SetWorking(value) => working = value,
            Step::SetCardOpen(value) => card_open = value,
            Step::SwitchView => {
                view = match view {
                    View::Conversation => View::Terminal,
                    View::Terminal => View::Conversation,
                };
            }
            Step::ComposerKey => {
                if view == View::Conversation {
                    let path = if card_open {
                        InterruptPath::CardOrOverlay
                    } else if working {
                        InterruptPath::ComposerWhileWorking
                    } else {
                        InterruptPath::ComposerWhileIdle
                    };
                    let decision = guard.apply_interrupt(path, working.then_some("Working"), now);
                    keys.push(KeyRecord {
                        at: now,
                        path,
                        decision,
                    });
                }
            }
            Step::TerminalKey => {
                let path = InterruptPath::for_terminal_handler(card_open);
                let decision = guard.decide_interrupt(path, now);
                keys.push(KeyRecord {
                    at: now,
                    path,
                    decision,
                });
            }
            Step::TextEdit => guard.note_user_text_edit(),
            Step::PromptRestored => guard.note_prompt_restored(now),
        }
    }
    keys
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn no_second_interrupt_inside_600_ms_after_a_stop_and_no_swallow_after_it(
        steps in proptest::collection::vec(step(), 0..120),
    ) {
        let keys = run(&steps);
        // The oracle reads the log of written Stops only, not the guard.
        let mut last_stop: Option<Instant> = None;
        for key in &keys {
            let since_stop = last_stop.map(|at| key.at.saturating_duration_since(at));
            let inside = since_stop.is_some_and(|since| since < STOP_POST_COOLDOWN);
            match key.decision {
                InterruptDecision::WriteAsStop => {
                    prop_assert_eq!(key.path, InterruptPath::ComposerWhileWorking);
                    prop_assert!(!inside, "a second Stop {since_stop:?} after a Stop");
                    last_stop = Some(key.at);
                }
                InterruptDecision::Write => {
                    prop_assert!(
                        !inside || key.path == InterruptPath::CardOrOverlay,
                        "{:?} written {since_stop:?} after a Stop",
                        key.path
                    );
                    prop_assert_ne!(key.path, InterruptPath::ComposerWhileWorking);
                }
                InterruptDecision::Swallow => {
                    prop_assert!(inside, "{:?} swallowed {since_stop:?} after the last Stop", key.path);
                    prop_assert_ne!(key.path, InterruptPath::CardOrOverlay);
                }
            }
        }
    }
}
