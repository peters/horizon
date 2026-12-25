//! What an away device shows when the home refuses its message.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{ComposerDraft, ComposerError, PROMPT_SUBMIT_ENTER_DELAY, QuestionFocus};
use horizon_core::PanelAgentState;
use horizon_core::sync::{SimulatedLinkRequest, SyncInputDelivery, SyncInputDispatch};
use horizon_netsim::CustomLinkParams;

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::stop_recovery::{empty_claude_screen, permission_claude_screen};
use super::{frame, key_press, key_release};
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::delivery::Deliveries;
use crate::terminal_widget::set_test_stop_guard_now;

pub(super) fn typed(pair: &mut SyncedAway, text: &str) {
    let _ = frame(&pair.away_ctx, &mut pair.away_app, vec![Event::Text(text.into())]);
}

pub(super) fn enter(pair: &mut SyncedAway) {
    for event in [
        key_press(Key::Enter, Modifiers::NONE),
        key_release(Key::Enter, Modifiers::NONE),
    ] {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, vec![event]);
    }
}

pub(super) fn composer(pair: &SyncedAway) -> &ComposerWidgetState {
    &pair.away_app.panel_render_caches.conversation_composers[&pair.away_panel_id]
}

pub(super) fn sent_inputs(pair: &SyncedAway) -> usize {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.input_records().len()
}

/// Send `North` as two inputs from the away device while a permission opens at home. The home tells the away device about the
/// permission from its own thread, so call [`slow_link`] first: the message then leaves before that news arrives.
fn send_north(pair: &mut SyncedAway) {
    pair.use_two_inputs();
    pair.show_at_home(permission_claude_screen(), "Esc to cancel");
    pair.away_app.board.focus(pair.away_panel_id);
    let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    typed(pair, "North");
    enter(pair);
    assert!(
        composer(pair).deliveries.waiting(),
        "not sent: {:?}, draft {:?}",
        composer(pair).submit_error(),
        composer(pair).draft.text
    );
    assert_eq!(sent_inputs(pair), 1);
}

/// Hold all news from the home back for longer than the steps of a test that act before the news arrives. One frame can
/// take more than 300 ms on a busy computer.
pub(super) fn slow_link(pair: &mut SyncedAway) {
    cut_for_slow_link(pair, 1_000);
    run_until(pair, "the slow connection", is_online);
}

pub(super) fn is_online(pair: &SyncedAway) -> bool {
    pair.away_app.sync.home_node_reachable("node-home-bg")
}

/// End the connection. The next one has this delay in each direction, so it needs more than one slow round trip.
pub(super) fn cut_for_slow_link(pair: &mut SyncedAway, delay_ms: u64) {
    let slow = CustomLinkParams::validated(delay_ms, 0, 0.0, None, None, None, None).expect("valid link");
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.set_simulated_link(Some(SimulatedLinkRequest::custom(slow)));
    run_until(pair, "the end of the connection", |pair| !is_online(pair));
}

fn finish_enter(pair: &mut SyncedAway) {
    let at = pair.t0 + PROMPT_SUBMIT_ENTER_DELAY;
    set_test_stop_guard_now(&pair.away_ctx, Some(at));
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, at);
}

/// The limit of a wait for news from the home. It only stops a test that hangs. During the wait, the away device can
/// end the connection of [`slow_link`] and connect again, which takes 6 seconds.
pub(super) const HANG_LIMIT: Duration = Duration::from_secs(60);

/// Run both computers until `done`.
pub(super) fn run_until(pair: &mut SyncedAway, what: &str, done: impl Fn(&SyncedAway) -> bool) {
    let until = Instant::now() + HANG_LIMIT;
    while !done(pair) {
        assert!(Instant::now() < until, "waiting for {what}");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn permission_reason() -> String {
    ComposerError::PermissionRequiresChoice.to_string()
}

#[test]
fn sync_message_refused_before_its_enter_comes_back_with_the_reason_of_the_home() {
    let mut pair = synced_away_claude_panel();
    slow_link(&mut pair);
    send_north(&mut pair);
    run_until(&mut pair, "the refusal of the text", |pair| {
        let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
        subscriber
            .input_records()
            .iter()
            .any(|record| record.detail == permission_reason())
    });
    finish_enter(&mut pair);
    assert_eq!(composer(&pair).draft.text, "North");
    assert_eq!(composer(&pair).submit_error(), Some(permission_reason().as_str()));
    assert_eq!(sent_inputs(&pair), 1, "no Enter follows a refused text");
}

#[test]
fn sync_message_refused_after_its_enter_comes_back_once_with_the_reason_of_the_home() {
    message_refused_after_its_enter("");
}

#[test]
fn sync_message_refused_after_its_enter_keeps_the_text_that_the_person_typed_later() {
    message_refused_after_its_enter("East");
}

fn message_refused_after_its_enter(next: &str) {
    let mut pair = synced_away_claude_panel();
    slow_link(&mut pair);
    send_north(&mut pair);
    finish_enter(&mut pair);
    let sent = sent_inputs(&pair);
    if !next.is_empty() {
        typed(&mut pair, next);
    }
    run_until(&mut pair, "the message to come back", |pair| {
        composer(pair).submit_error().is_some()
    });
    let state = composer(&pair);
    assert_eq!(state.submit_error(), Some(permission_reason().as_str()));
    assert_eq!(state.draft.text, if next.is_empty() { "North" } else { next });
    assert_eq!(state.has_unsent_drafts(), !next.is_empty(), "keep the later draft");
    assert_eq!(sent_inputs(&pair), sent, "the message is not sent again by itself");

    pair.show_at_home(empty_claude_screen(), "plan mode on");
    for _ in 0..5 {
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    }
    assert_eq!(composer(&pair).draft.text, if next.is_empty() { "North" } else { next });
    assert_eq!(sent_inputs(&pair), sent);
}

#[test]
fn only_a_wholly_refused_text_returns_and_the_reason_is_one_bounded_line() {
    let pair = synced_away_claude_panel();
    let terminal = pair
        .away_app
        .board
        .panel(pair.away_panel_id)
        .and_then(|panel| panel.terminal())
        .expect("terminal");
    let mut messages = Deliveries::new();
    for text in ["North", "East", "South", "West"] {
        let mut draft = ComposerDraft::new();
        draft.set_text(text).expect("short draft");
        let SyncInputDispatch::Tracked(paste) = terminal.write_input_with_receipt(text.as_bytes()) else {
            panic!("tracked input");
        };
        messages.begin(terminal.instance_id(), paste, &draft);
        assert!(messages.finish(terminal.write_input_with_receipt(b"\r"), pair.t0));
    }
    // North: the text is refused. East: only its Enter is refused. South: unknown. West: delivered.
    let long = format!("\u{1b}[31mNo\n{}", "x".repeat(500));
    let refusals = [Some(long), None, Some(String::new()), None, None, None];
    let results = [
        SyncInputDelivery::Delivered,
        SyncInputDelivery::Unknown,
        SyncInputDelivery::Delivered,
    ];
    let (refusals, results) = (RefCell::new(refusals.into_iter()), RefCell::new(results.into_iter()));
    let refused = messages.split_refused(
        |_| {
            results
                .borrow_mut()
                .next()
                .expect("one result for each text that is not refused")
        },
        |_| refusals.borrow_mut().next().expect("no further question"),
    );
    let [north, east] = refused.as_slice() else {
        panic!("expected two refused messages, got {}", refused.len());
    };
    assert_eq!(north.draft.as_ref().map(|draft| draft.text.as_str()), Some("North"));
    assert!(north.reason.starts_with("[31mNox") && north.reason.chars().count() == 200);
    assert!(east.draft.is_none(), "the text of this message is in the terminal");
    assert_eq!(east.reason, "The other device did not accept the message.");
    assert_eq!(messages.outstanding(), 2);
}

macro_rules! multi_select_screen {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-multi-",
            $name,
            ".txt"
        ))
    };
}

/// The bytes that paint a recorded `screen` over the whole terminal.
pub(super) fn whole_screen(screen: &str) -> Vec<u8> {
    format!("\x1b[H\x1b[J{}", screen.replace('\n', "\r\n")).into_bytes()
}

pub(super) fn show_question(pair: &mut SyncedAway, screen: &str, text: &str, focus: QuestionFocus) {
    pair.show_at_home(&whole_screen(screen), text);
    run_until(pair, "the question on the away device", |pair| {
        matches!(
            pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0),
            Some(PanelAgentState::QuestionOpen(question)) if question.focus() == focus
        )
    });
}

/// The key to the Submit row goes out between the text and the Enter. The away device once held that key back.
#[test]
fn sync_own_answer_of_a_multi_select_question_reaches_the_submit_row_and_is_submitted() {
    let mut pair = synced_away_claude_panel();
    show_question(
        &mut pair,
        multi_select_screen!("open"),
        "Which fruits?",
        QuestionFocus::Choice,
    );
    pair.away_app.board.focus(pair.away_panel_id);
    let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    typed(&mut pair, "Fig");
    enter(&mut pair);
    assert_eq!(sent_inputs(&pair), 1, "{:?}", composer(&pair).submit_error());

    show_question(
        &mut pair,
        multi_select_screen!("own-filled"),
        "Fig",
        QuestionFocus::OwnAnswer,
    );
    let after_text = pair.t0 + PROMPT_SUBMIT_ENTER_DELAY;
    pair.away_app
        .poll_delayed_composer_writes_at(&pair.away_ctx, after_text);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(sent_inputs(&pair), 2, "the key to the Submit row");

    let too_early = after_text + PROMPT_SUBMIT_ENTER_DELAY;
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, too_early);
    assert_eq!(sent_inputs(&pair), 2, "no Enter on the own-answer row");

    show_question(
        &mut pair,
        multi_select_screen!("submit-row"),
        "Fig",
        QuestionFocus::Submit,
    );
    let on_submit_row = too_early + PROMPT_SUBMIT_ENTER_DELAY;
    pair.away_app
        .poll_delayed_composer_writes_at(&pair.away_ctx, on_submit_row);
    assert_eq!(sent_inputs(&pair), 3, "the Enter");
    run_until(&mut pair, "the answers of the home", |pair| {
        let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
        subscriber.input_records().iter().all(|record| record.outcome.is_some())
    });
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    for record in subscriber.input_records() {
        assert_eq!(format!("{:?}", record.outcome), "Some(Delivered)", "{}", record.detail);
    }
    assert_eq!(composer(&pair).submit_error(), None);
    assert!(composer(&pair).draft.is_empty());
}
