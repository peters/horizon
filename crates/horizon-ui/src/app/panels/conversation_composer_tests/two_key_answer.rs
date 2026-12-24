//! **Submit** of a multi-select card on an away device: a key to the `Submit` row, and then an Enter. The card must
//! show what became of the Enter, because the first key alone answers nothing.

use std::time::Duration;

use horizon_conversation::{ComposerAction, PROMPT_SUBMIT_ENTER_DELAY, QuestionFocus};
use horizon_core::sync::SyncInputDispatch;

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::mirrored_question::{away_state, card_sign, last_result, paint_away};
use super::refused_delivery::{cut_for_slow_link, is_online, run_until, sent_inputs, show_question};
use crate::terminal_widget::set_test_stop_guard_now;

const OPEN: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-multi-open.txt");
const SUBMIT_ROW: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-multi-submit-row.txt");
const NOT_SENT: Option<&str> = Some("Answer not sent. Try again.");

/// Open the card on the away device, and press **Submit** there.
fn press_submit(pair: &mut SyncedAway) {
    show_question(pair, OPEN, "Which fruits?", QuestionFocus::Choice);
    paint_away(pair);
    let painted = away_state(pair);
    let actions = vec![ComposerAction::SubmitQuestion];
    pair.away_app
        .execute_composer_actions(&pair.away_ctx, pair.away_panel_id, actions, painted);
    assert_eq!(sent_inputs(pair), 1, "the key to the Submit row");
    assert_eq!(card_sign(pair), None);
}

fn show_submit_row(pair: &mut SyncedAway) {
    show_question(pair, SUBMIT_ROW, "enter to confirm", QuestionFocus::Submit);
    paint_away(pair);
}

/// Run the delayed Enter `after` the press, and paint the card.
fn run_enter(pair: &mut SyncedAway, after: Duration) {
    let at = pair.t0 + after;
    set_test_stop_guard_now(&pair.away_ctx, Some(at));
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, at);
    paint_away(pair);
}

#[test]
fn sync_submit_of_a_multi_select_card_has_no_sign_when_the_home_gets_its_enter() {
    let mut pair = synced_away_claude_panel();
    press_submit(&mut pair);
    assert_eq!(last_result(&mut pair).0, "Delivered");
    show_submit_row(&mut pair);
    assert_eq!(card_sign(&pair), None, "the Enter still waits");

    run_enter(&mut pair, PROMPT_SUBMIT_ENTER_DELAY);
    assert_eq!(sent_inputs(&pair), 2, "the Enter");
    assert_eq!(last_result(&mut pair).0, "Delivered");
    paint_away(&mut pair);
    assert_eq!(card_sign(&pair), None);
}

/// The home got the first key, but its screen never shows the cursor on the `Submit` row.
#[test]
fn sync_submit_of_a_multi_select_card_without_its_enter_was_not_sent() {
    let mut pair = synced_away_claude_panel();
    press_submit(&mut pair);
    assert_eq!(last_result(&mut pair).0, "Delivered");
    run_enter(&mut pair, PROMPT_SUBMIT_ENTER_DELAY);
    assert_eq!(card_sign(&pair), None, "the row can still come");

    run_enter(&mut pair, Duration::from_secs(4));
    assert_eq!(sent_inputs(&pair), 1, "no Enter on an option row");
    assert_eq!(card_sign(&pair), NOT_SENT);

    // The next press is a new answer.
    let painted = away_state(&pair);
    let actions = vec![ComposerAction::SubmitQuestion];
    pair.away_app
        .execute_composer_actions(&pair.away_ctx, pair.away_panel_id, actions, painted);
    paint_away(&mut pair);
    assert_eq!((sent_inputs(&pair), card_sign(&pair)), (2, None));
}

#[test]
fn sync_enter_of_a_multi_select_card_that_the_device_refuses_was_not_sent() {
    let mut pair = synced_away_claude_panel();
    press_submit(&mut pair);
    assert_eq!(last_result(&mut pair).0, "Delivered");
    show_submit_row(&mut pair);
    cut_for_slow_link(&mut pair, 1_000);
    run_until(&mut pair, "the slow connection", |pair| {
        is_online(pair)
            && matches!(
                pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0),
                Some(horizon_core::PanelAgentState::QuestionOpen(question)) if question.focus() == QuestionFocus::Submit
            )
    });
    let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
    let terminal = panel.terminal().expect("mirror terminal");
    let filled = (0..500).any(|_| matches!(terminal.write_input_with_receipt(b"x"), SyncInputDispatch::Refused));
    assert!(filled, "the outbox is full");
    let queued = sent_inputs(&pair);

    run_enter(&mut pair, PROMPT_SUBMIT_ENTER_DELAY);
    assert_eq!(sent_inputs(&pair), queued, "the Enter did not enter the outbox");
    assert_eq!(card_sign(&pair), NOT_SENT);
}
