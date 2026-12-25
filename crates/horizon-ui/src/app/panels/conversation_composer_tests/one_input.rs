//! A message of an away device that goes to the home as one input with its Enter (SYNC-204).

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::time::Duration;

use alacritty_terminal::term::TermMode;
use egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, Vec2};
use horizon_conversation::ComposerDraft;
use horizon_core::sync::{SyncInputDispatch, SyncInputOutcome, SyncSubmitResult};

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::refused_delivery::{
    HANG_LIMIT, composer, cut_for_slow_link, permission_reason, run_until, sent_inputs, slow_link, typed,
};
use super::stop_recovery::{empty_claude_screen, permission_claude_screen};
use super::{collect_texts, frame, key_press, key_release};
use crate::conversation_composer::delivery::OneInputMessage;

mod after_reconnect;
mod reason_after_cut;

const UNKNOWN: &str = "Delivery unknown. Check the terminal before sending again.";
const CHECK: &str = "The message was not sent. Check the terminal, then send it again.";

/// The away device with the keyboard in the field, and a home with an empty input field.
fn ready_pair() -> SyncedAway {
    let mut pair = synced_away_claude_panel();
    pair.show_at_home(empty_claude_screen(), "plan mode on");
    pair.away_app.board.focus(pair.away_panel_id);
    // Until the mirror shows that the program takes a paste, a message goes as two inputs.
    run_until(&mut pair, "the screen on the away device", |pair| {
        let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
        let terminal = panel.terminal().expect("terminal");
        terminal.mode().contains(TermMode::BRACKETED_PASTE)
    });
    pair
}

/// Send `text` as one input. The home can answer a few milliseconds later. When it cannot confirm the text in its
/// field, this device sends the text again as two inputs. It acts on an answer only at the start of a pass, so the
/// first count comes directly after the one pass of the key press.
fn send(pair: &mut SyncedAway, text: &str) {
    let before = sent_inputs(pair);
    typed(pair, text);
    let passes = pair
        .away_ctx
        .options_mut(|options| std::mem::replace(&mut options.max_passes, NonZeroUsize::MIN));
    let press = vec![key_press(Key::Enter, Modifiers::NONE)];
    let _ = frame(&pair.away_ctx, &mut pair.away_app, press);
    pair.away_ctx.options_mut(|options| options.max_passes = passes);
    assert_waits_as_one_input(pair, before + 1);

    let release = vec![key_release(Key::Enter, Modifiers::NONE)];
    let _ = frame(&pair.away_ctx, &mut pair.away_app, release);
    if composer(pair).deliveries.oldest_one_input().is_some() {
        assert_waits_as_one_input(pair, before + 1);
    }
}

/// A message waits for its result, and no other input goes out or waits for its time.
fn assert_waits_as_one_input(pair: &SyncedAway, inputs: usize) {
    let state = composer(pair);
    assert_eq!(sent_inputs(pair), inputs, "{:?}", state.submit_error());
    assert!(!state.deliveries.waiting(), "no second input waits for its time");
    assert!(state.deliveries.oldest_one_input().is_some());
    assert!(
        !pair
            .away_app
            .delayed_composer_writes
            .has_pending_for_panel(pair.away_panel_id)
    );
    assert!(state.draft.is_empty());
}

/// Send `text`, and take the message before the result of the home. Use [`slow_link`] first.
///
/// The device compares the slow connection with the times that it knows. Without a time of this connection, it ends
/// it 1.5 seconds after the message, and a test that then gives the result finds the device offline.
fn sent_message(pair: &mut SyncedAway, text: &str) -> OneInputMessage {
    run_until(pair, "an answer over the slow connection", |pair| {
        let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
        let time = subscriber.hub_latency().rtt_p95();
        time.is_some_and(|time| time >= Duration::from_secs(1))
    });
    send(pair, text);
    take_message(pair)
}

pub(super) fn take_message(pair: &mut SyncedAway) -> OneInputMessage {
    let composers = &mut pair.away_app.panel_render_caches.conversation_composers;
    let composer = composers.get_mut(&pair.away_panel_id).expect("composer");
    let mut ended = composer
        .deliveries
        .settle_one_input(pair.t0, |_| SyncSubmitResult::Unknown);
    let (message, _) = ended.pop().expect("one message");
    assert!(ended.is_empty());
    message
}

pub(super) fn end(pair: &mut SyncedAway, message: OneInputMessage, result: &SyncSubmitResult) {
    let (ctx, panel) = (pair.away_ctx.clone(), pair.away_panel_id);
    pair.away_app
        .end_one_input_message(&ctx, panel, message, result, pair.t0);
}

fn clear(pair: &mut SyncedAway) {
    let composers = &mut pair.away_app.panel_render_caches.conversation_composers;
    let composer = composers.get_mut(&pair.away_panel_id).expect("composer");
    composer.draft = ComposerDraft::new();
    composer.clear_submit_error();
}

/// An agent folds such a long line, so the home cannot read it in the field and refuses to submit it.
fn folded_message() -> String {
    "parcel ".repeat(120).trim_end().to_owned()
}

fn outcomes(pair: &SyncedAway) -> Vec<Option<SyncInputOutcome>> {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    let records = subscriber.input_records();
    records.iter().map(|record| record.outcome).collect()
}

/// The home typed nothing for the one input, and then the text and the Enter one time each.
fn assert_arrives_as_two_inputs(pair: &mut SyncedAway) {
    run_until(pair, "the results", |pair| {
        let ended = outcomes(pair);
        ended.len() == 3 && ended.iter().all(Option::is_some)
    });
    assert_eq!(
        outcomes(pair),
        [
            Some(SyncInputOutcome::SubmitUnavailable),
            Some(SyncInputOutcome::Delivered),
            Some(SyncInputOutcome::Delivered)
        ]
    );
}

fn painted(pair: &mut SyncedAway) -> String {
    let out = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    let texts: Vec<String> = collect_texts(&out).into_iter().map(|(text, _)| text).collect();
    texts.join("\n")
}

#[test]
fn sync_message_goes_as_one_input_and_the_home_writes_its_enter() {
    let mut pair = ready_pair();
    let line = pair.home_line();
    send(&mut pair, "North");
    let shown = painted(&mut pair);
    assert!(shown.contains("Sending") && shown.contains("North"), "{shown}");

    // The person writes the next message. The home types the text, and then its program shows it in the field. The
    // home writes no Enter for a text that was in the field before.
    typed(&mut pair, "East");
    run_until(&mut pair, "the text at the home", |pair| pair.home_typed_since(&line));
    let screen = String::from_utf8(empty_claude_screen().to_vec()).expect("text");
    let with_text = screen.replace("❯\u{a0}", "❯\u{a0}North");
    assert_ne!(with_text, screen);
    pair.show_at_home(with_text.as_bytes(), "North");
    run_until(&mut pair, "the result", |pair| {
        composer(pair).deliveries.oldest_one_input().is_none()
    });
    assert!(painted(&mut pair).contains("Sent to terminal"));
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).draft.text, "East");
    assert_eq!(composer(&pair).history.len(), 1);
    assert_eq!(sent_inputs(&pair), 1);
}

#[test]
fn sync_refused_message_with_its_enter_comes_back_with_the_reason_of_the_home() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    pair.show_at_home(permission_claude_screen(), "Esc to cancel");
    send(&mut pair, "North");
    run_until(&mut pair, "the refusal", |pair| composer(pair).submit_error().is_some());
    assert_eq!(composer(&pair).submit_error(), Some(permission_reason().as_str()));
    assert_eq!(composer(&pair).draft.text, "North");
    assert_eq!(sent_inputs(&pair), 1, "no Enter and no text follows");
}

#[test]
fn sync_message_that_can_stand_in_the_terminal_never_comes_back_and_is_never_sent_again() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    for (text, result, words) in [
        (
            "North",
            SyncSubmitResult::NotSubmitted("somebody typed in the terminal".into()),
            "Not submitted: somebody typed in the terminal. Check the terminal before sending again.",
        ),
        (
            "East",
            SyncSubmitResult::NotSubmitted(String::new()),
            "Not submitted. Check the terminal before sending again.",
        ),
        ("South", SyncSubmitResult::Unknown, UNKNOWN),
    ] {
        let message = sent_message(&mut pair, text);
        let sent = sent_inputs(&pair);
        end(&mut pair, message, &result);
        assert_eq!(composer(&pair).submit_error(), Some(words));
        assert!(composer(&pair).draft.is_empty() && !composer(&pair).has_unsent_drafts());
        assert_eq!(sent_inputs(&pair), sent);
        clear(&mut pair);
    }
    assert_eq!(
        composer(&pair).history.len(),
        3,
        "each text stays in the history of the field"
    );
}

#[test]
fn sync_message_that_the_home_cannot_submit_goes_one_time_as_two_inputs() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    end(&mut pair, message, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&pair).submit_error(), None);
    assert!(composer(&pair).deliveries.waiting());
    assert_eq!(sent_inputs(&pair), 2, "the text");
    let at = pair.t0 + Duration::from_secs(1);
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, at);
    assert_eq!(sent_inputs(&pair), 3, "its Enter");
    assert!(
        !pair
            .away_app
            .delayed_composer_writes
            .has_pending_for_panel(pair.away_panel_id)
    );
    pair.away_app
        .poll_delayed_composer_writes_at(&pair.away_ctx, at + Duration::from_secs(1));
    assert_eq!(sent_inputs(&pair), 3);
    assert!(composer(&pair).draft.is_empty());
}

/// The home answers this message itself.
#[test]
fn sync_message_that_the_home_cannot_read_in_the_field_still_arrives_one_time() {
    let mut pair = ready_pair();
    send(&mut pair, &folded_message());
    run_until(&mut pair, "the text on the older way", |pair| sent_inputs(pair) == 2);
    assert!(composer(&pair).deliveries.oldest_one_input().is_none());
    let later = std::time::Instant::now() + Duration::from_secs(1);
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, later);
    assert_arrives_as_two_inputs(&mut pair);
    assert_eq!(composer(&pair).submit_error(), None);
    assert!(composer(&pair).draft.is_empty());
}

#[test]
fn sync_message_does_not_go_as_two_inputs_behind_a_later_message_or_into_another_state() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let first = sent_message(&mut pair, "North");
    let _second = sent_message(&mut pair, "East");
    end(&mut pair, first, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&pair).submit_error(), Some(CHECK));
    assert_eq!(composer(&pair).draft.text, "North");
    assert_eq!(sent_inputs(&pair), 2);
    clear(&mut pair);

    let third = sent_message(&mut pair, "South");
    pair.away_app
        .sync
        .insert_pending_away_model_switch_for_test(pair.away_panel_id, 200, "test-model", "medium");
    end(&mut pair, third, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&pair).submit_error(), Some(CHECK));
    assert_eq!(composer(&pair).draft.text, "South");
    assert_eq!(sent_inputs(&pair), 3);
}

#[test]
fn sync_message_comes_back_when_a_key_for_the_terminal_followed_it() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
    let key = panel.terminal().expect("terminal").write_input_with_receipt(b"x");
    assert!(matches!(key, SyncInputDispatch::Tracked(_)));
    end(&mut pair, message, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&pair).submit_error(), Some(CHECK));
    assert_eq!(composer(&pair).draft.text, "North");
    let later = pair.t0 + Duration::from_secs(1);
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, later);
    assert_eq!(sent_inputs(&pair), 2, "the message and the key, and nothing after them");
}

#[test]
fn sync_message_goes_one_time_as_two_inputs_when_its_result_comes_after_a_cut() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    send(&mut pair, &folded_message());
    // The message or its result is lost on the way.
    cut_for_slow_link(&mut pair, 200);
    assert_eq!(outcomes(&pair), [None], "no result before the cut");
    run_until(&mut pair, "the text on the older way", |pair| sent_inputs(pair) == 2);
    let later = std::time::Instant::now() + Duration::from_secs(1);
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, later);
    assert_arrives_as_two_inputs(&mut pair);
    assert_eq!(composer(&pair).submit_error(), None);
    assert!(composer(&pair).draft.is_empty());
}

/// The message is one Send of the person, so the older way does not act on the view or on the history again.
#[test]
fn sync_message_on_the_older_way_is_not_a_second_send() {
    let mut pair = ready_pair();
    let mut screen = String::from("\x1b[?2004h");
    for turn in 1..=40 {
        let _ = write!(
            screen,
            "❯ Inspect sensor {turn:02}.\r\n\r\n⏺ Station {turn:02} is nominal.\r\n\r\n"
        );
    }
    screen += "────────────────────\r\n❯\u{a0}\r\n────────────────────\r\n";
    pair.show_at_home(screen.as_bytes(), "Station 40 is nominal");
    let until = std::time::Instant::now() + HANG_LIMIT;
    while !painted(&mut pair).contains("Station 40 is nominal") {
        assert!(std::time::Instant::now() < until, "waiting for the conversation");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
    }
    slow_link(&mut pair);
    let message = sent_message(&mut pair, "North");
    let settle = |pair: &mut SyncedAway| {
        for _ in 0..30 {
            let _ = painted(pair);
        }
    };
    settle(&mut pair);

    // The person scrolls up after the Send.
    let output = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    let texts = collect_texts(&output);
    let reply = texts.iter().find(|(text, _)| text.contains("is nominal"));
    let at = reply.expect("a reply").1.center();
    for _ in 0..4 {
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 150.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: MouseWheelSource::Trackpad,
        };
        let events = vec![Event::PointerMoved(at), wheel];
        let _ = frame(&pair.away_ctx, &mut pair.away_app, events);
    }
    settle(&mut pair);
    let place = |pair: &SyncedAway| {
        let view = &pair.away_app.panel_render_caches.conversation_views[&pair.away_panel_id];
        (view.is_following_tail(), view.scroll_offset_y())
    };
    let (follows, before) = place(&pair);
    assert!(!follows, "the wheel scrolls up");

    end(&mut pair, message, &SyncSubmitResult::TwoInputs);
    let later = pair.t0 + Duration::from_secs(1);
    pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, later);
    assert_eq!(sent_inputs(&pair), 3, "the one input, the text and the Enter");
    settle(&mut pair);
    let (follows, after) = place(&pair);
    assert!(!follows && (after - before).abs() < 0.5, "{before} to {after}");
    assert_eq!(composer(&pair).history.len(), 1);
}

#[test]
fn sync_result_of_a_message_counts_when_its_panel_is_not_drawn() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    pair.show_at_home(permission_claude_screen(), "Esc to cancel");
    send(&mut pair, "North");
    let until = std::time::Instant::now() + HANG_LIMIT;
    while composer(&pair).submit_error().is_none() {
        assert!(std::time::Instant::now() < until, "waiting for the refusal");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        pair.away_app.poll_delayed_composer_writes_at(&pair.away_ctx, pair.t0);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(composer(&pair).draft.text, "North");
}

#[test]
fn sync_second_message_does_not_wait_for_the_enter_of_the_first() {
    let mut pair = ready_pair();
    slow_link(&mut pair);
    send(&mut pair, "North");
    typed(&mut pair, "East");
    let _ = frame(
        &pair.away_ctx,
        &mut pair.away_app,
        vec![key_press(Key::Enter, Modifiers::NONE), Event::PointerGone],
    );
    assert_eq!(sent_inputs(&pair), 2);
    assert_eq!(composer(&pair).submit_error(), None);
    assert_eq!(composer(&pair).deliveries.outstanding(), 2);
}
