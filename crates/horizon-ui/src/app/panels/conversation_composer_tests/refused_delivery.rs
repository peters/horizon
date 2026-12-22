//! What an away device shows when the home refuses its message.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{ComposerDraft, ComposerError, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::sync::{SimulatedLinkRequest, SyncInputDelivery, SyncInputDispatch};
use horizon_netsim::CustomLinkParams;

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::stop_recovery::{empty_claude_screen, permission_claude_screen};
use super::{frame, key_press, key_release};
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::delivery::Deliveries;
use crate::terminal_widget::set_test_stop_guard_now;

fn typed(pair: &mut SyncedAway, text: &str) {
    let _ = frame(&pair.away_ctx, &mut pair.away_app, vec![Event::Text(text.into())]);
}

fn enter(pair: &mut SyncedAway) {
    for event in [
        key_press(Key::Enter, Modifiers::NONE),
        key_release(Key::Enter, Modifiers::NONE),
    ] {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, vec![event]);
    }
}

fn composer(pair: &SyncedAway) -> &ComposerWidgetState {
    &pair.away_app.panel_render_caches.conversation_composers[&pair.away_panel_id]
}

fn sent_inputs(pair: &SyncedAway) -> usize {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.input_records().len()
}

/// Send `North` from the away device while a permission opens at home. The home tells the away device about the
/// permission from its own thread, so call [`slow_link`] first: the message then leaves before that news arrives.
fn send_north(pair: &mut SyncedAway) {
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

/// Hold all news from the home back for longer than the delay of the Enter.
fn slow_link(pair: &mut SyncedAway) {
    let slow = CustomLinkParams::validated(300, 0, 0.0, None, None, None, None).expect("valid link");
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.set_simulated_link(Some(SimulatedLinkRequest::custom(slow)));
    // The link changes with a new connection. That connection needs more than one slow round trip.
    let is_online = |pair: &SyncedAway| pair.away_app.sync.home_node_reachable("node-home-bg");
    run_until(pair, "the end of the fast connection", |pair| !is_online(pair));
    run_until(pair, "the slow connection", is_online);
}

fn finish_enter(pair: &mut SyncedAway) {
    let at = pair.t0 + PROMPT_SUBMIT_ENTER_DELAY;
    set_test_stop_guard_now(&pair.away_ctx, Some(at));
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, at);
}

/// Run both computers until `done`.
fn run_until(pair: &mut SyncedAway, what: &str, done: impl Fn(&SyncedAway) -> bool) {
    let until = Instant::now() + Duration::from_secs(8);
    while !done(pair) {
        assert!(Instant::now() < until, "waiting for {what}");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn permission_reason() -> String {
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
    for next in ["", "East"] {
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
