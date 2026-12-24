//! The answer of a question card on an away device. It names its question, so a late answer never reaches the next one.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::ComposerAction;
use horizon_core::sync::RemoteConversationStatus;
use horizon_core::{PanelAgentState, active_question};

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::refused_delivery::{run_until, sent_inputs, slow_link, whole_screen};
use super::stop_recovery::permission_claude_screen;
use super::{frame, key_press, key_release};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../horizon-conversation/tests/fixtures/",
            $name,
            ".txt"
        ))
    };
}

/// A recorded screen with a question, and its first choice.
type Asked = (&'static str, &'static str);

const FIRST_OF_TWO: Asked = (screen!("terminal/q4-two-questions"), "SQLite (Recommended)");
const SECOND_OF_TWO: Asked = (screen!("claude-2-1-355-tabs-second"), "Red");
const REVIEW_PAGE: Asked = (screen!("claude-2-1-355-tabs-review"), "Submit answers");

/// Show the question at home and paint its card on the away device.
fn open_card(pair: &mut SyncedAway, (screen, choice): Asked) {
    pair.show_at_home(&whole_screen(screen), choice);
    run_until(pair, "the question on the away device", |pair| is_asked(pair, choice));
    paint_away(pair);
}

/// Paint the away device until its card has its place and the keyboard. A new connection takes the keyboard from the
/// field, and a click on the card gives it back.
fn paint_away(pair: &mut SyncedAway) {
    pair.away_app.board.focus(pair.away_panel_id);
    for _ in 0..3 {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
        let composers = &mut pair.away_app.panel_render_caches.conversation_composers;
        composers
            .get_mut(&pair.away_panel_id)
            .expect("composer")
            .request_focus();
    }
    let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
}

/// True when the newest conversation from the home asks the question with the first `choice`. The away device can have
/// painted an older one.
fn is_asked(pair: &SyncedAway, choice: &str) -> bool {
    let sync = &pair.away_app.sync;
    let (node, remote) = sync.remote_panel_key(pair.away_panel_id).expect("a mirror");
    let subscriber = sync.subscriber().expect("subscriber");
    subscriber.remote_conversation(&node, &remote).is_some_and(|newest| {
        matches!(newest.status, RemoteConversationStatus::Document(ref document)
            if active_question(Some(document)).is_some_and(|question| question.options[0].label == choice))
    })
}

fn away_state(pair: &SyncedAway) -> PanelAgentState {
    let state = pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0);
    state.expect("the state of the away panel")
}

/// Press the key of the first choice on the away device.
fn press_one(pair: &mut SyncedAway) {
    let press = vec![key_press(Key::Num1, Modifiers::NONE), Event::Text("1".into())];
    for events in [press, vec![key_release(Key::Num1, Modifiers::NONE)]] {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, events);
    }
}

/// The outcome of the last input of the away device and the reason of the home.
fn last_result(pair: &mut SyncedAway) -> (String, String) {
    let last = |pair: &SyncedAway| pair.away_app.sync.subscriber()?.input_records().pop();
    run_until(pair, "the result of the answer", |pair| {
        last(pair).is_some_and(|record| record.outcome.is_some())
    });
    let record = last(pair).expect("an input");
    (format!("{:?}", record.outcome.expect("an outcome")), record.detail)
}

#[test]
fn sync_answer_of_each_open_card_of_an_away_device_is_delivered() {
    let mut pair = synced_away_claude_panel();
    for (sent, asked) in [FIRST_OF_TWO, SECOND_OF_TWO, REVIEW_PAGE].into_iter().enumerate() {
        open_card(&mut pair, asked);
        press_one(&mut pair);
        assert_eq!(sent_inputs(&pair), sent + 1, "{}", asked.1);
        assert_eq!(
            last_result(&mut pair),
            ("Delivered".into(), String::new()),
            "{}",
            asked.1
        );
    }
}

#[test]
fn sync_late_answer_of_an_away_card_answers_neither_the_next_question_nor_a_permission() {
    for (next, text) in [
        (whole_screen(SECOND_OF_TWO.0), SECOND_OF_TWO.1),
        (permission_claude_screen().to_vec(), "Do you want to proceed?"),
    ] {
        let mut pair = synced_away_claude_panel();
        slow_link(&mut pair);
        open_card(&mut pair, FIRST_OF_TWO);

        pair.show_at_home(&next, text);
        assert!(
            is_asked(&pair, FIRST_OF_TWO.1),
            "the away device still shows the first question"
        );
        press_one(&mut pair);
        assert_eq!(sent_inputs(&pair), 1, "{text}");
        let changed = "this question changed or closed; nothing was typed";
        assert_eq!(last_result(&mut pair), ("PromptStale".into(), changed.into()), "{text}");
    }
}

/// The next question can arrive between the paint of a card and the answer in the same frame.
#[test]
fn sync_answer_of_an_away_card_is_not_sent_for_a_question_that_the_card_does_not_show() {
    let mut pair = synced_away_claude_panel();
    let answer = |pair: &mut SyncedAway, painted| {
        let actions = vec![ComposerAction::AnswerQuestion { option: 0 }];
        pair.away_app
            .execute_composer_actions(&pair.away_ctx, pair.away_panel_id, actions, painted);
    };
    open_card(&mut pair, FIRST_OF_TWO);
    let painted = away_state(&pair);

    pair.show_at_home(&whole_screen(SECOND_OF_TWO.0), SECOND_OF_TWO.1);
    let until = Instant::now() + Duration::from_secs(8);
    while !is_asked(&pair, SECOND_OF_TWO.1) {
        assert!(Instant::now() < until, "the away device never got the second question");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
    answer(&mut pair, painted);
    assert_eq!(sent_inputs(&pair), 0);

    paint_away(&mut pair);
    let painted = away_state(&pair);
    answer(&mut pair, painted);
    assert_eq!(sent_inputs(&pair), 1);
    assert_eq!(last_result(&mut pair), ("Delivered".into(), String::new()));
}
