//! The answer of a question card on an away device. It names its question, so a late answer never reaches the next one.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{ComposerAction, Question, QuestionCardForm};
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
pub(super) type Asked = (&'static str, &'static str);

pub(super) const FIRST_OF_TWO: Asked = (screen!("terminal/q4-two-questions"), "SQLite (Recommended)");
pub(super) const SECOND_OF_TWO: Asked = (screen!("claude-2-1-355-tabs-second"), "Red");
const QUESTION_CHANGED: &str = "The question changed. Read it before you answer.";
const REVIEW_PAGE: Asked = (screen!("claude-2-1-355-tabs-review"), "Submit answers");

/// Show the question at home and paint its card on the away device.
pub(super) fn open_card(pair: &mut SyncedAway, (screen, choice): Asked) {
    pair.show_at_home(&whole_screen(screen), choice);
    run_until(pair, "the question on the away device", |pair| is_asked(pair, choice));
    paint_away(pair);
}

/// Paint the away device until its card has its place and the keyboard.
pub(super) fn paint_away(pair: &mut SyncedAway) {
    pair.away_app.board.focus(pair.away_panel_id);
    for _ in 0..4 {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    }
}

/// The open question in the newest conversation from the home. The away device can have painted an older one.
fn newest_question(pair: &SyncedAway) -> Option<Question> {
    let sync = &pair.away_app.sync;
    let (node, remote) = sync.remote_panel_key(pair.away_panel_id).expect("a mirror");
    let newest = sync.subscriber()?.remote_conversation(&node, &remote)?;
    match newest.status {
        RemoteConversationStatus::Document(ref document) => active_question(Some(document)).cloned(),
        _ => None,
    }
}

/// True when the newest question has the first `choice`. A question has no options while its last row is missing on
/// the screen of the home.
pub(super) fn is_asked(pair: &SyncedAway, choice: &str) -> bool {
    newest_question(pair)
        .and_then(|question| question.options.into_iter().next())
        .is_some_and(|first| first.label == choice)
}

pub(super) fn away_state(pair: &SyncedAway) -> PanelAgentState {
    let state = pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0);
    state.expect("the state of the away panel")
}

/// The sentence of the sign of an answer that has no good result.
pub(super) fn card_sign(pair: &SyncedAway) -> Option<&str> {
    let composer = &pair.away_app.panel_render_caches.conversation_composers[&pair.away_panel_id];
    composer.submit_error()
}

/// Press the key of the first choice on the away device.
pub(super) fn press_one(pair: &mut SyncedAway) {
    let press = vec![key_press(Key::Num1, Modifiers::NONE), Event::Text("1".into())];
    for events in [press, vec![key_release(Key::Num1, Modifiers::NONE)]] {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, events);
    }
}

/// The outcome of the last input of the away device and the reason of the home.
pub(super) fn last_result(pair: &mut SyncedAway) -> (String, String) {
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
        paint_away(&mut pair);
        assert_eq!(card_sign(&pair), None, "{}", asked.1);
    }
}

/// The home can read its terminal between two parts of a screen that the agent writes. The review page without its last
/// row is not a question.
#[test]
fn sync_card_of_a_question_without_its_last_row_has_no_answer_until_the_screen_is_complete() {
    let mut pair = synced_away_claude_panel();
    for (screen, choice) in [FIRST_OF_TWO, SECOND_OF_TWO] {
        let (rows, _keys) = screen.trim_end().rsplit_once('\n').expect("a row with the keys");
        pair.show_at_home(&whole_screen(rows), choice);
        run_until(&mut pair, "the question without its last row", |pair| {
            newest_question(pair).is_some_and(|question| question.options.is_empty())
        });
        paint_away(&mut pair);
        assert_eq!(
            away_state(&pair),
            PanelAgentState::QuestionOpen(QuestionCardForm::Fallback)
        );
        press_one(&mut pair);
        assert_eq!(sent_inputs(&pair), 0, "{choice}");

        open_card(&mut pair, (screen, choice));
    }
}

#[test]
fn sync_late_answer_of_an_away_card_answers_neither_the_next_question_nor_a_permission() {
    let mut pair = synced_away_claude_panel();
    slow_link(&mut pair);
    for (sent, (next, text)) in [
        (whole_screen(SECOND_OF_TWO.0), SECOND_OF_TWO.1),
        (permission_claude_screen().to_vec(), "Do you want to proceed?"),
    ]
    .into_iter()
    .enumerate()
    {
        open_card(&mut pair, FIRST_OF_TWO);

        pair.show_at_home(&next, text);
        assert!(
            is_asked(&pair, FIRST_OF_TWO.1),
            "the away device still shows the first question"
        );
        press_one(&mut pair);
        assert_eq!(sent_inputs(&pair), sent + 1, "{text}");
        let changed = "this question changed or closed; nothing was typed";
        assert_eq!(last_result(&mut pair), ("PromptStale".into(), changed.into()), "{text}");
        paint_away(&mut pair);
        if text == SECOND_OF_TWO.1 {
            assert_eq!(card_sign(&pair), Some(QUESTION_CHANGED));
        } else {
            // This prompt has no card, so the panel shows the terminal. The banner reports the answer there.
            assert_eq!(away_state(&pair), PanelAgentState::WaitingForInput);
            assert!(
                pair.away_app
                    .sync
                    .notice_text()
                    .is_some_and(|notice| notice.contains(changed))
            );
        }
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
    assert_eq!(card_sign(&pair), Some(QUESTION_CHANGED));
    let painted = away_state(&pair);
    answer(&mut pair, painted);
    assert_eq!(sent_inputs(&pair), 1);
    assert_eq!(last_result(&mut pair), ("Delivered".into(), String::new()));
}
