//! What an away device shows when an answer that it pressed never leaves the device.

use std::time::{Duration, Instant};

use horizon_core::PanelAgentState;
use horizon_core::sync::{SimulatedLinkRequest, SyncInputDispatch};
use horizon_netsim::CustomLinkParams;

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::{VIEWPORT, click_at, collect_texts, frame, raw_input, run_app_frame_with_input};

const QUESTION: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-multi-open.txt");

fn run_until(pair: &mut SyncedAway, what: &str, done: impl Fn(&SyncedAway) -> bool) {
    let until = Instant::now() + Duration::from_secs(8);
    while !done(pair) {
        assert!(Instant::now() < until, "waiting for {what}");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn question_open(pair: &SyncedAway) -> bool {
    matches!(
        pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0),
        Some(PanelAgentState::QuestionOpen(_))
    )
}

fn sent_inputs(pair: &SyncedAway) -> usize {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.input_records().len()
}

fn away_texts(pair: &mut SyncedAway) -> Vec<String> {
    let output = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    collect_texts(&output).into_iter().map(|(text, _)| text).collect()
}

fn press_pear(pair: &mut SyncedAway) {
    // The card ignores the second click of a double click.
    let mut later = raw_input(VIEWPORT, None);
    later.time = Some(pair.away_ctx.input(|input| input.time) + 1.0);
    let _ = run_app_frame_with_input(&pair.away_ctx, &mut pair.away_app, later);
    let output = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    let pear = collect_texts(&output).into_iter().find(|(text, _)| text == "Pear");
    let (_, rect) = pear.expect("the Pear option of the question card");
    let _ = click_at(&pair.away_ctx, &mut pair.away_app, rect.center());
    let _ = pair.away_app.poll_sync(&pair.away_ctx, false);
}

fn open_question(pair: &mut SyncedAway) {
    let screen = format!("\x1b[H\x1b[J{}", QUESTION.replace('\n', "\r\n"));
    pair.show_at_home(screen.as_bytes(), "Which fruits?");
    run_until(pair, "the question on the away device", question_open);
    pair.away_app.board.focus(pair.away_panel_id);
}

fn sign_at_the_card(pair: &SyncedAway) -> Option<String> {
    let composer = &pair.away_app.panel_render_caches.conversation_composers[&pair.away_panel_id];
    composer.submit_error().map(ToString::to_string)
}

/// The time of the banner ends.
fn expire_banner(pair: &mut SyncedAway) {
    let long_ago = Instant::now()
        .checked_sub(Duration::from_mins(1))
        .expect("a minute ago");
    pair.away_app.sync.set_notice(String::new(), long_ago);
    let _ = pair.away_app.poll_sync(&pair.away_ctx, false);
    assert_eq!(pair.away_app.sync.notice_text(), None);
}

/// The link changes with a new connection, which shows the question again.
fn change_link(pair: &mut SyncedAway, link: CustomLinkParams) {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.set_simulated_link(Some(SimulatedLinkRequest::custom(link)));
    let changed = Instant::now();
    let online = |pair: &SyncedAway| pair.away_app.sync.home_node_reachable("node-home-bg");
    run_until(pair, "the end of the fast connection", |_| {
        changed.elapsed() > Duration::from_millis(1_500)
    });
    run_until(pair, "the new connection", |pair| online(pair) && question_open(pair));
}

#[test]
fn sync_an_answer_that_the_device_refuses_is_reported_each_time() {
    let mut pair = synced_away_claude_panel();
    open_question(&mut pair);
    let slow = CustomLinkParams::validated(400, 0, 0.0, None, None, None, None).expect("valid link");
    change_link(&mut pair, slow);
    press_pear(&mut pair);
    assert_eq!(sent_inputs(&pair), 1, "a press sends one input");
    let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
    let terminal = panel.terminal().expect("mirror terminal");
    let filled = (0..500).any(|_| matches!(terminal.write_input_with_receipt(b"x"), SyncInputDispatch::Refused));
    assert!(filled, "the outbox is full");
    let _ = pair.away_app.poll_sync(&pair.away_ctx, false);
    let queued = sent_inputs(&pair);
    let mut seen = Vec::new();
    for _ in 0..2 {
        expire_banner(&mut pair);
        press_pear(&mut pair);
        let _ = away_texts(&mut pair);
        let notice = pair.away_app.sync.notice_text().map(str::to_owned);
        seen.push((notice, sign_at_the_card(&pair)));
    }
    let records = pair.away_app.sync.subscriber().expect("subscriber").input_records();
    assert_eq!(records.len(), queued, "both answers were refused on the away device");
    assert!(
        records.iter().all(|record| record.outcome.is_none()),
        "no answer of the home yet"
    );
    let not_sent = Some("Answer not sent. Try again.".to_owned());
    assert!(
        seen.iter().all(|(_, card)| *card == not_sent),
        "(banner, card) for each press: {seen:?}"
    );
}

#[test]
fn sync_an_answer_into_a_dead_link_has_a_sign_and_blocks_a_second_press() {
    let mut pair = synced_away_claude_panel();
    open_question(&mut pair);
    // The link works for eight seconds. Then no byte passes, and the connection stays open.
    let silent = CustomLinkParams::validated(0, 0, 0.0, None, None, Some(8), Some(300)).expect("valid link");
    let start = Instant::now();
    change_link(&mut pair, silent);
    while start.elapsed() < Duration::from_millis(8_600) {
        let _ = away_texts(&mut pair);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(question_open(&pair), "the card is still open");
    expire_banner(&mut pair);
    let before = sent_inputs(&pair);
    press_pear(&mut pair);
    assert_eq!(sent_inputs(&pair), before + 1);
    let pressed = Instant::now();
    // The device can find out in this time that the link is down.
    let badges = ["Still sending", "Waiting for network"];
    while !away_texts(&mut pair).iter().any(|text| badges.contains(&text.as_str())) {
        assert!(pressed.elapsed() < Duration::from_secs(10), "no sign");
        std::thread::sleep(Duration::from_millis(50));
    }
    press_pear(&mut pair);
    assert_eq!(sent_inputs(&pair), before + 1, "the first answer can still arrive");
}
