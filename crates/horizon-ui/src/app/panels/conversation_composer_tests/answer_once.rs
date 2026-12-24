//! One painted card gets one answer. The agent can show its next prompt before the card does, so a second key or
//! click waits for the next painted card.

use std::time::Duration;

use egui::{Key, Modifiers};
use horizon_core::{PanelId, PanelKind, active_permission, active_question};

use super::super::HorizonApp;
use super::background_shell::synced_away_claude_panel;
use super::mirrored_question::{FIRST_OF_TWO, SECOND_OF_TWO, last_result, open_card, press_one};
use super::permission_card::CLAUDE_CMD_PERMISSION;
use super::refused_delivery::{sent_inputs, slow_link, whole_screen};
use super::stop_recovery::{TestClock, feed_screen};
use super::{
    CapturedWrites, QUESTION_MULTI_FIXTURE, add_capturing_panel, app_with_flag, click_at, collect_texts,
    find_text_rect, frame, key_press, key_release, take_writes, wait_for_conversation, wait_for_doc,
};
use crate::terminal_widget::set_test_stop_guard_now;

const FIRST_COMMAND: &str = "rm -rf build_dir";
const NEXT_COMMAND: &str = "rm -rf harbor";
/// Longer than the time that an answered card waits for the agent.
const PAST_THE_LIMIT: Duration = Duration::from_millis(1_100);

fn open(ctx: &egui::Context, app: &mut HorizonApp, screen: &[u8]) -> (PanelId, CapturedWrites) {
    let (id, writes) = add_capturing_panel(app, PanelKind::Claude, screen, [40.0, 40.0], [760.0, 560.0]);
    let _ = wait_for_doc(ctx, app, id);
    let _ = frame(ctx, app, Vec::new());
    (id, writes)
}

fn press(ctx: &egui::Context, app: &mut HorizonApp, key: Key) {
    let _ = frame(ctx, app, vec![key_press(key, Modifiers::NONE)]);
    let _ = frame(ctx, app, vec![key_release(key, Modifiers::NONE)]);
}

fn shows(ctx: &egui::Context, app: &mut HorizonApp, needle: &str) -> bool {
    let out = frame(ctx, app, Vec::new());
    collect_texts(&out).iter().any(|(text, _)| text == needle)
}

fn next_permission() -> Vec<u8> {
    let next = String::from_utf8_lossy(CLAUDE_CMD_PERMISSION).replace(FIRST_COMMAND, NEXT_COMMAND);
    whole_screen(&next.replace("\r\n", "\n"))
}

#[test]
fn a_second_press_or_click_does_not_answer_the_same_permission_again() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (_, writes) = open(&ctx, &mut app, CLAUDE_CMD_PERMISSION);
    assert!(!shows(&ctx, &mut app, "Sent"));

    press(&ctx, &mut app, Key::Num1);
    assert!(shows(&ctx, &mut app, "Sent"), "the card shows that the answer went out");
    press(&ctx, &mut app, Key::Num1);
    press(&ctx, &mut app, Key::Enter);
    let out = frame(&ctx, &mut app, Vec::new());
    let no = find_text_rect(&out, "No").expect("the card is still painted");
    let _ = click_at(&ctx, &mut app, no.center());
    assert_eq!(take_writes(&writes), vec![b"1".to_vec()], "one prompt gets one answer");

    press(&ctx, &mut app, Key::Escape);
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()], "Escape always works");
}

#[test]
fn a_second_press_does_not_answer_a_permission_that_is_not_painted() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (id, writes) = open(&ctx, &mut app, CLAUDE_CMD_PERMISSION);
    press(&ctx, &mut app, Key::Num1);
    feed_screen(&app, id, &next_permission());
    let painted = collect_texts(&frame(&ctx, &mut app, vec![key_press(Key::Num1, Modifiers::NONE)]));
    assert!(
        !painted.iter().any(|(text, _)| text == NEXT_COMMAND),
        "the person has not seen the next command"
    );
    let _ = frame(&ctx, &mut app, vec![key_release(Key::Num1, Modifiers::NONE)]);
    assert_eq!(
        take_writes(&writes),
        vec![b"1".to_vec()],
        "the second press must not approve a command that the card did not show"
    );

    let _ = wait_for_conversation(&ctx, &mut app, id, "the next command", |conv| {
        active_permission(conv.current().as_deref())
            .and_then(|prompt| prompt.code.as_ref())
            .is_some_and(|code| code.text.contains(NEXT_COMMAND))
    });
    assert!(shows(&ctx, &mut app, NEXT_COMMAND));
    assert!(!shows(&ctx, &mut app, "Sent"), "the next card has no answer");
    press(&ctx, &mut app, Key::Num1);
    assert_eq!(
        take_writes(&writes),
        vec![b"1".to_vec()],
        "no time limit holds the answer of a painted card"
    );
}

#[test]
fn two_quick_presses_answer_one_question_of_a_form() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (id, writes) = open(&ctx, &mut app, &whole_screen(FIRST_OF_TWO.0));
    press(&ctx, &mut app, Key::Num1);
    feed_screen(&app, id, &whole_screen(SECOND_OF_TWO.0));
    press(&ctx, &mut app, Key::Num1);
    assert_eq!(take_writes(&writes), vec![b"1".to_vec()]);

    let _ = wait_for_conversation(&ctx, &mut app, id, "the second question", |conv| {
        active_question(conv.current().as_deref()).is_some_and(|question| {
            let first = question.options.first();
            first.is_some_and(|option| option.label == SECOND_OF_TWO.1)
        })
    });
    let _ = frame(&ctx, &mut app, Vec::new());
    press(&ctx, &mut app, Key::Num1);
    assert_eq!(
        take_writes(&writes),
        vec![b"1".to_vec()],
        "the painted question gets its answer"
    );
}

/// The reader can see a form before the agent has drawn its choices.
#[test]
fn a_question_without_choices_gets_no_answer_until_its_choices_are_painted() {
    const TITLE: &str = "Question";
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let cut = include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/q5-cut-in-middle.txt");
    let (id, writes) = open(&ctx, &mut app, &whole_screen(cut));
    let current = app.board.panel(id).expect("panel").conversation().current();
    assert!(active_question(current.as_deref()).is_some_and(|question| question.options.is_empty()));

    for key in [Key::Num1, Key::Num2, Key::Num9, Key::Enter] {
        press(&ctx, &mut app, key);
    }
    let out = frame(&ctx, &mut app, Vec::new());
    let title = find_text_rect(&out, TITLE).expect("the card is painted");
    let _ = click_at(&ctx, &mut app, title.center());
    assert_eq!(
        take_writes(&writes),
        Vec::<Vec<u8>>::new(),
        "there is no choice to send"
    );
    assert!(!shows(&ctx, &mut app, "Sent"), "nothing holds the next answer");

    feed_screen(&app, id, &whole_screen(SECOND_OF_TWO.0));
    let _ = wait_for_conversation(&ctx, &mut app, id, "the choices", |conv| {
        active_question(conv.current().as_deref()).is_some_and(|question| !question.options.is_empty())
    });
    // The field has the number keys of the card, and the click on the title took them away.
    let out = frame(&ctx, &mut app, Vec::new());
    let field = find_text_rect(&out, "Or write your own answer").expect("the field is painted");
    let _ = click_at(&ctx, &mut app, field.center());
    press(&ctx, &mut app, Key::Num1);
    assert_eq!(
        take_writes(&writes),
        vec![b"1".to_vec()],
        "the painted choices can be used"
    );
}

/// The agent can lose a key, or ask the same thing again.
#[test]
fn a_card_that_stays_open_can_be_answered_again_after_a_time() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (_, writes) = open(&ctx, &mut app, CLAUDE_CMD_PERMISSION);
    press(&ctx, &mut app, Key::Num1);
    clock.advance(PAST_THE_LIMIT);
    assert!(!shows(&ctx, &mut app, "Sent"));
    press(&ctx, &mut app, Key::Num1);
    assert_eq!(take_writes(&writes), vec![b"1".to_vec(), b"1".to_vec()]);
}

#[test]
fn ticks_of_a_multi_select_question_do_not_wait() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let _clock = TestClock::new(&ctx);
    let (_, writes) = open(&ctx, &mut app, &whole_screen(QUESTION_MULTI_FIXTURE));
    press(&ctx, &mut app, Key::Num1);
    press(&ctx, &mut app, Key::Num2);
    assert_eq!(take_writes(&writes), vec![b"1".to_vec(), b"2".to_vec()]);
}

/// The answer of an away device can be longer on its way than the time limit.
#[test]
fn sync_second_press_waits_for_the_result_of_the_first_answer() {
    let mut pair = synced_away_claude_panel();
    slow_link(&mut pair);
    open_card(&mut pair, FIRST_OF_TWO);

    press_one(&mut pair);
    assert_eq!(sent_inputs(&pair), 1);
    assert!(shows(&pair.away_ctx, &mut pair.away_app, "Sending"));
    let later = pair.t0 + 3 * PAST_THE_LIMIT;
    set_test_stop_guard_now(&pair.away_ctx, Some(later));
    press_one(&mut pair);
    assert_eq!(sent_inputs(&pair), 1, "the first answer has no result");

    assert_eq!(last_result(&mut pair).0, "Delivered");
    assert!(shows(&pair.away_ctx, &mut pair.away_app, "Sent"));
    press_one(&mut pair);
    assert_eq!(sent_inputs(&pair), 1, "the home has a moment to show its next prompt");
    set_test_stop_guard_now(&pair.away_ctx, Some(later + PAST_THE_LIMIT));
    let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    press_one(&mut pair);
    assert_eq!(sent_inputs(&pair), 2);
}
