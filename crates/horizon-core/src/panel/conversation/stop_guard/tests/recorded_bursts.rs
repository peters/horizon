//! Replays of the recorded habit bursts from the checks with the real
//! programs, with their exact key times, and of the review cases.

use std::time::Instant;

use super::{at_micros, at_millis};
use crate::panel::conversation::stop_guard::{InterruptDecision, InterruptPath, StopGuard};

const WORKING: InterruptPath = InterruptPath::ComposerWhileWorking;
const IDLE: InterruptPath = InterruptPath::ComposerWhileIdle;
const TERMINAL: InterruptPath = InterruptPath::TerminalHandler;
const CARD: InterruptPath = InterruptPath::CardOrOverlay;

/// Apply `keys` (offset in microseconds from the first key, path) in order
/// and return the decisions.
fn replay(keys: &[(u64, InterruptPath)]) -> Vec<InterruptDecision> {
    let t0 = Instant::now();
    let mut guard = StopGuard::new();
    keys.iter()
        .map(|&(micros, path)| guard.apply_interrupt(path, Some("Working"), at_micros(t0, micros)))
        .collect()
}

fn one_stop_then_swallowed(count: usize) -> Vec<InterruptDecision> {
    let mut expected = vec![InterruptDecision::WriteAsStop];
    expected.resize(count, InterruptDecision::Swallow);
    expected
}

#[test]
fn recorded_burst_a_stop_clicks_then_unfocused_terminal_esc_blocked_on_claude_and_codex() {
    // Run 3, Claude Code, burst A: Stop click, Stop clicks 2 and 3 on the
    // still-working composer, then Esc twice through the terminal handler
    // after the program went idle.
    let claude = [
        (0, WORKING),
        (210_900, WORKING),
        (391_400, WORKING),
        (516_800, TERMINAL),
        (595_200, TERMINAL),
    ];
    assert_eq!(replay(&claude), one_stop_then_swallowed(claude.len()));

    // The same run as first reported, with the times of the two Kitty Esc
    // presses that opened the rewind view: +194, +389, +498 and +573 ms.
    let claude_report = [
        (0, WORKING),
        (194_000, WORKING),
        (389_000, WORKING),
        (498_000, TERMINAL),
        (573_000, TERMINAL),
    ];
    assert_eq!(replay(&claude_report), one_stop_then_swallowed(claude_report.len()));

    // Run 3, Codex, burst A: Esc press and release are separate writes.
    let codex = [
        (0, WORKING),
        (191_400, WORKING),
        (388_000, WORKING),
        (514_200, TERMINAL),
        (537_500, TERMINAL),
        (594_800, TERMINAL),
    ];
    assert_eq!(replay(&codex), one_stop_then_swallowed(codex.len()));
}

#[test]
fn recorded_burst_b_early_stop_restore_switched_send_and_unfocused_esc_blocked() {
    // Run 3, Claude Code, burst B: Stop at +0, a click on the switched Send
    // control at +254.4 ms, the prompt restore at +265.4 ms, a second click at
    // +430.8 ms, and Esc through the terminal handler at +559.6 ms.
    let t0 = Instant::now();
    let mut claude = StopGuard::new();
    assert_eq!(
        claude.apply_interrupt(WORKING, Some("Working"), t0),
        InterruptDecision::WriteAsStop
    );
    assert!(claude.is_send_button_disabled(at_micros(t0, 254_400)));
    claude.note_prompt_restored(at_micros(t0, 265_400));
    assert!(claude.is_send_button_disabled(at_micros(t0, 430_800)));
    assert!(claude.is_enter_submit_blocked(at_micros(t0, 430_800)));
    assert_eq!(
        claude.apply_interrupt(TERMINAL, None, at_micros(t0, 559_600)),
        InterruptDecision::Swallow
    );
    assert!(!claude.is_send_button_disabled(at_millis(t0, 600)));
    assert!(!claude.is_enter_submit_blocked(at_millis(t0, 600)));

    // Run 3, Codex, burst B: a click on the switched Send control at
    // +173.7 ms, then Esc press and release twice through the terminal handler.
    let mut codex = StopGuard::new();
    assert_eq!(
        codex.apply_interrupt(WORKING, Some("Working (1s)"), t0),
        InterruptDecision::WriteAsStop
    );
    assert!(codex.is_send_button_disabled(at_micros(t0, 173_700)));
    for micros in [372_500, 401_000, 514_300, 538_000] {
        assert_eq!(
            codex.apply_interrupt(TERMINAL, None, at_micros(t0, micros)),
            InterruptDecision::Swallow,
            "+{micros} us"
        );
    }
}

#[test]
fn recorded_burst_c_composer_focused_5x_esc_burst_sends_single_interrupt() {
    // Run 3, both programs, burst C: Esc five times 80 ms apart with focus in
    // the composer. The program goes idle after the second press, and Claude
    // Code restores the prompt at +243.6 ms.
    let t0 = Instant::now();
    let mut guard = StopGuard::new();
    assert_eq!(
        guard.apply_interrupt(WORKING, Some("Working"), t0),
        InterruptDecision::WriteAsStop
    );
    assert_eq!(
        guard.apply_interrupt(WORKING, Some("Working"), at_millis(t0, 80)),
        InterruptDecision::Swallow
    );
    assert_eq!(
        guard.apply_interrupt(IDLE, None, at_millis(t0, 160)),
        InterruptDecision::Swallow
    );
    assert_eq!(
        guard.apply_interrupt(IDLE, None, at_millis(t0, 240)),
        InterruptDecision::Swallow
    );
    guard.note_prompt_restored(at_micros(t0, 243_600));
    assert_eq!(
        guard.apply_interrupt(IDLE, None, at_millis(t0, 320)),
        InterruptDecision::Swallow
    );
    // After the window, Esc in the idle composer is written again.
    assert_eq!(
        guard.apply_interrupt(IDLE, None, at_millis(t0, 600)),
        InterruptDecision::Write
    );
}

#[test]
fn recorded_early_bursts_from_runs_1_and_2_send_single_interrupt() {
    // claude-10-ep1-burst: Stop clicks at +0, +40 and +80 ms, idle at about
    // +130 ms, trailing Esc at +149.4 and +165.2 ms.
    let claude_ep1 = [
        (0, WORKING),
        (40_000, WORKING),
        (80_000, WORKING),
        (149_400, IDLE),
        (165_200, IDLE),
    ];
    assert_eq!(replay(&claude_ep1), one_stop_then_swallowed(claude_ep1.len()));

    // codex-10a-burst: Stop at +0, trailing Esc at +160.8 and +176.1 ms, and a
    // Stop in the next turn one second later.
    let codex_10a = [(0, WORKING), (160_800, IDLE), (176_100, IDLE), (1_050_000, WORKING)];
    assert_eq!(
        replay(&codex_10a),
        vec![
            InterruptDecision::WriteAsStop,
            InterruptDecision::Swallow,
            InterruptDecision::Swallow,
            InterruptDecision::WriteAsStop,
        ]
    );

    // claude-10a-single-ep: Stop at +0, restore at +136.2 ms, a click on the
    // switched Send control at +248.9 ms, Enter on the restored prompt at
    // +500.5 ms, trailing Esc at +529.9 and +577.6 ms.
    let t0 = Instant::now();
    let mut guard = StopGuard::new();
    assert_eq!(
        guard.apply_interrupt(WORKING, Some("Working"), t0),
        InterruptDecision::WriteAsStop
    );
    guard.note_prompt_restored(at_micros(t0, 136_200));
    assert!(guard.is_send_button_disabled(at_micros(t0, 248_900)));
    assert!(guard.is_enter_submit_blocked(at_micros(t0, 500_500)));
    assert_eq!(
        guard.apply_interrupt(IDLE, None, at_micros(t0, 529_900)),
        InterruptDecision::Swallow
    );
    assert_eq!(
        guard.apply_interrupt(IDLE, None, at_micros(t0, 577_600)),
        InterruptDecision::Swallow
    );
    assert!(!guard.is_send_button_disabled(at_millis(t0, 600)));
    assert!(!guard.is_enter_submit_blocked(at_millis(t0, 600)));
}

#[test]
fn recorded_deliberate_keys_after_the_window_are_written() {
    // Run 4: an Esc that arrived 2.8 ms after the window was written, and so
    // were the deliberate Esc presses at 700 ms and 1,000 ms.
    for micros in [602_800, 629_900, 700_000, 1_000_000] {
        assert_eq!(
            replay(&[(0, WORKING), (micros, IDLE)]),
            vec![InterruptDecision::WriteAsStop, InterruptDecision::Write],
            "+{micros} us"
        );
        assert_eq!(
            replay(&[(0, WORKING), (micros, TERMINAL)]),
            vec![InterruptDecision::WriteAsStop, InterruptDecision::Write],
            "+{micros} us"
        );
    }
    // Run 4: Esc to an open question card at +379.2 ms and to an open
    // permission card at +378.2 ms was written at once.
    for micros in [378_200, 379_200] {
        assert_eq!(
            replay(&[(0, WORKING), (micros, CARD)]),
            vec![InterruptDecision::WriteAsStop, InterruptDecision::Write]
        );
    }
    // Run 4: with no Stop sent, Esc twice 100 ms apart in Terminal view is
    // written twice.
    assert_eq!(
        replay(&[(0, TERMINAL), (100_000, TERMINAL)]),
        vec![InterruptDecision::Write, InterruptDecision::Write]
    );
}

#[test]
fn review_round_3_stop_in_a_turn_that_started_in_another_view_is_written() {
    // Stop in Conversation view. The person then uses Terminal view: the agent
    // goes idle and a new turn starts there, and no code of the Conversation
    // view runs. Back in Conversation view, the first Stop of the new turn is
    // written, because the guard holds no state that a view must advance.
    let t0 = Instant::now();
    let mut guard = StopGuard::new();
    assert_eq!(
        guard.apply_interrupt(WORKING, Some("Working (4s)"), t0),
        InterruptDecision::WriteAsStop
    );
    let back = at_millis(t0, 30_000);
    assert_eq!(
        guard.apply_interrupt(WORKING, Some("Working (2s)"), back),
        InterruptDecision::WriteAsStop
    );
    // Composer Esc and composer Ctrl+C give the same path value, so the same
    // holds for them one window later.
    assert_eq!(
        guard.apply_interrupt(WORKING, Some("Working (3s)"), at_millis(back, 600)),
        InterruptDecision::WriteAsStop
    );
}

#[test]
fn review_view_switch_inside_the_window_keeps_the_window() {
    // Stop at +0 in Conversation view, Terminal view at +100 ms, Esc and
    // Ctrl+C there at +200 and +250 ms, Conversation view again at +300 ms,
    // Stop at +350 ms, Stop at +650 ms.
    let keys = [
        (0, WORKING),
        (200_000, TERMINAL),
        (250_000, TERMINAL),
        (350_000, WORKING),
        (650_000, WORKING),
    ];
    assert_eq!(
        replay(&keys),
        vec![
            InterruptDecision::WriteAsStop,
            InterruptDecision::Swallow,
            InterruptDecision::Swallow,
            InterruptDecision::Swallow,
            InterruptDecision::WriteAsStop,
        ]
    );
}
