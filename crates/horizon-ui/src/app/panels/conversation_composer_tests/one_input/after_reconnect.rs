//! The state of the connection at the result decides if a message goes on the older way, not the copy that the window
//! reads a few times each second.

use std::time::{Duration, Instant};

use horizon_core::sync::{SyncInputOutcome, SyncSubmitResult, SyncSubscriber};
use horizon_sync_protocol::ClientInputPayload;

use super::super::background_shell::SyncedAway;
use super::super::frame;
use super::super::refused_delivery::{
    HANG_LIMIT, composer, cut_for_slow_link, is_online, run_until, sent_inputs, slow_link,
};
use super::{CHECK, assert_arrives_as_two_inputs, end, folded_message, outcomes, ready_pair, send, sent_message};

const HOME: &str = "node-home-bg";
const OFFLINE: &str = "Draft not queued. Send it when connected.";

fn subscriber(pair: &SyncedAway) -> &SyncSubscriber {
    pair.away_app.sync.subscriber().expect("subscriber")
}

/// The copy of the window says that the home is `online`. Only the next frame of the away device reads the board again.
fn window_says(pair: &mut SyncedAway, online: bool) {
    let mut board = subscriber(pair).board_summary().expect("board");
    let home = board.nodes.iter_mut().find(|node| node.node_id == HOME);
    home.expect("home").online = online;
    pair.away_app.sync.set_cached_summary_for_test(board);
}

fn finish_enter(pair: &mut SyncedAway) {
    let later = Instant::now() + Duration::from_secs(1);
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, later);
}

/// The program of the home got the text one time, and then the Enter.
fn assert_typed_one_time(pair: &mut SyncedAway, text: &str) {
    run_until(pair, "the Enter at the home", |pair| {
        pair.typed_at_home().ends_with('\r')
    });
    assert_eq!(pair.typed_at_home(), format!("\x1b[200~{text}\x1b[201~\r"));
}

#[test]
fn sync_message_goes_as_two_inputs_when_its_result_comes_before_the_window_reads_the_new_board() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    send(&mut pair, &folded_message());
    cut_for_slow_link(&mut pair, 200);
    window_says(&mut pair, false);

    let until = Instant::now() + HANG_LIMIT;
    while outcomes(&pair) != [Some(SyncInputOutcome::SubmitUnavailable)] {
        assert!(Instant::now() < until, "waiting for the result");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        subscriber(&pair).is_online() && !is_online(&pair),
        "only the copy is old"
    );
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, pair.t0);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(sent_inputs(&pair), 2, "the text");
    finish_enter(&mut pair);
    assert_arrives_as_two_inputs(&mut pair);
    assert_typed_one_time(&mut pair, &folded_message());
    assert_eq!(composer(&pair).submit_error(), None);
    assert!(composer(&pair).draft.is_empty());
}

#[test]
fn sync_message_comes_back_when_its_connection_ended_and_the_window_still_says_online() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    // The next connection needs more than 10 seconds.
    cut_for_slow_link(&mut pair, 5_000);
    window_says(&mut pair, true);
    end(&mut pair, message, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&pair).submit_error(), Some(OFFLINE));
    assert_eq!(composer(&pair).draft.text, "North");
    finish_enter(&mut pair);
    assert_eq!(sent_inputs(&pair), 1, "nothing follows the message");
}

#[test]
fn sync_message_never_goes_as_two_inputs_to_another_home_or_panel() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    let mut other_home = message.clone();
    other_home.node = "another-home".into();
    end(&mut pair, other_home, &SyncSubmitResult::TwoInputs);
    assert_eq!(
        composer(&pair).submit_error(),
        Some(OFFLINE),
        "no board shows this home"
    );
    assert_eq!(composer(&pair).draft.text, "North");
    super::clear(&mut pair);

    let mut other_panel = message;
    other_panel.panel = "another-panel".into();
    end(&mut pair, other_panel, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&pair).submit_error(), Some(CHECK));
    assert_eq!(composer(&pair).draft.text, "North");
    finish_enter(&mut pair);
    assert_eq!(sent_inputs(&pair), 1);
}

#[test]
fn sync_message_that_this_device_cannot_send_again_comes_back_with_the_reason() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    // No result comes over the slow connection during these steps, so the inputs for another panel fill the outbox.
    let full = (0..100).any(|_| {
        let key = ClientInputPayload::RawBytes(b"x".to_vec());
        subscriber(&pair)
            .enqueue_input(HOME, "another-panel", key, 30_000)
            .is_err()
    });
    assert!(full, "the outbox has a limit");
    let sent = sent_inputs(&pair);
    end(&mut pair, message, &SyncSubmitResult::TwoInputs);
    assert_eq!(
        composer(&pair).submit_error(),
        Some("The message was not sent: sync input outbox is full. Check the terminal, then send it again.")
    );
    assert_eq!(composer(&pair).draft.text, "North");
    finish_enter(&mut pair);
    assert_eq!(sent_inputs(&pair), sent, "no text and no Enter follows");
}

/// The home typed the text, but the connection ends before its answer arrives. The device then sends the same input
/// again, and the hub knows the number of this input.
#[test]
fn sync_message_arrives_one_time_when_the_connection_ends_between_its_two_inputs() {
    let mut pair = ready_pair();
    cut_for_slow_link(&mut pair, 500);
    run_until(&mut pair, "the slow connection", is_online);
    send(&mut pair, &folded_message());
    run_until(&mut pair, "the text at the home", |pair| {
        !pair.typed_at_home().is_empty()
    });
    assert_eq!(sent_inputs(&pair), 2);
    cut_for_slow_link(&mut pair, 200);
    finish_enter(&mut pair);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(sent_inputs(&pair), 3, "the Enter waits for the connection");
    assert_arrives_as_two_inputs(&mut pair);
    assert_typed_one_time(&mut pair, &folded_message());
    assert_eq!(composer(&pair).submit_error(), None);
    assert!(composer(&pair).draft.is_empty());
}
